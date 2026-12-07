//! Resumable ECMAScript `ToPropertyDescriptor`.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_access::{Get, Selection, select_named};
use jillclimb_call::{Arguments, CallStep};
use jillclimb_coerce::to_boolean;
use jillclimb_heap::{Heap, HeapHost, PropertyRead};
use jillclimb_intrinsic::ReflectMethod;
use jillclimb_policy::{Budget, Fault};
use jillclimb_property::{Change, Partial};
use jillclimb_value::{ObjectId, Value};

#[derive(Clone, Copy, Debug)]
pub enum Read {
    Complete(Partial),
    Invalid,
    Intercept(Resume),
    Getter {
        callee: ObjectId,
        receiver: ObjectId,
        resume: Resume,
    },
}

/// Only fields already observed are retained. A getter can change a later
/// field on the object or anywhere along its prototype chain.
#[derive(Clone, Copy, Debug)]
pub struct Resume {
    object: ObjectId,
    field: Field,
    phase: Phase,
    update: Partial,
    mixed: bool,
}

impl Resume {
    /// Continue with a normal return. The caller propagates a
    /// throw without resuming the read or changing the target property.
    pub fn read<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        returned: Value,
    ) -> Result<Read, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.check(host)?;
        heap.check_value(returned)?;
        self.advance(host, budget, heap, Some(returned))
    }

    /// A has trap can alter the chain before the subsequent Get. Both
    /// operations must start at the original attributes object.
    pub async fn intercept<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let method = match self.phase {
            Phase::Ordinary => return Err(Fault::InvalidState),
            Phase::Has => ReflectMethod::Has,
            Phase::Get => ReflectMethod::Get,
        };
        let mut units = [0; "configurable".len()];
        let name = self.field.name(&mut units).ok_or(Fault::InvalidState)?;
        let request = |heap: &Heap<H>, key| {
            jillclimb_proxy_trap::reflect(
                heap,
                method,
                Arguments::Two([Value::Object(self.object), Value::String(key)]),
                self,
            )
        };
        if let Some(key) = heap.find(host, budget, name)? {
            return request(heap, key);
        }
        pin!(heap.reserve(host, budget, 1, name.len())).await?;
        let mut batch = heap.batch();
        let key = batch.intern(host, budget, name)?;
        let step = request(&batch, key)?;
        budget.check(host)?;
        batch.commit();
        Ok(step)
    }

    fn advance<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        mut returned: Option<Value>,
    ) -> Result<Read, Fault<H::Error>>
    where
        H: HeapHost,
    {
        loop {
            let value = match (self.phase, returned.take()) {
                (Phase::Has, Some(Value::Boolean(true))) => {
                    self.phase = Phase::Get;
                    return Ok(Read::Intercept(self));
                }
                (Phase::Has, Some(Value::Boolean(false))) => None,
                (Phase::Has, _) | (Phase::Get, None) => return Err(Fault::InvalidState),
                (Phase::Ordinary | Phase::Get, Some(value)) => Some(value),
                (Phase::Ordinary, None) => {
                    let mut units = [0; "configurable".len()];
                    let name = self.field.name(&mut units).ok_or(Fault::InvalidState)?;
                    match select_named(host, budget, heap, self.object, name)? {
                        Selection::Absent | Selection::Namespace(PropertyRead::Absent) => None,
                        Selection::Indexed(..) => return Err(Fault::InvalidState),
                        Selection::Proxy(_) | Selection::Namespace(PropertyRead::Uninitialized) => {
                            self.phase = Phase::Has;
                            return Ok(Read::Intercept(self));
                        }
                        Selection::Own(desc)
                        | Selection::Namespace(PropertyRead::Present(desc)) => {
                            match Get::from_descriptor(desc) {
                                Get::Value(value) => Some(value),
                                Get::Getter(callee) => {
                                    return Ok(Read::Getter {
                                        callee,
                                        receiver: self.object,
                                        resume: self,
                                    });
                                }
                            }
                        }
                    }
                }
            };
            self.phase = Phase::Ordinary;
            if let Some(value) = value {
                match self.field {
                    Field::Enumerable => self.update.enumerable = Some(to_boolean(heap, value)?),
                    Field::Configurable => {
                        self.update.configurable = Some(to_boolean(heap, value)?)
                    }
                    Field::Value => {
                        self.update.change = Change::Data {
                            value: Some(value),
                            writable: None,
                        };
                    }
                    Field::Writable => {
                        let writable = Some(to_boolean(heap, value)?);
                        if let Change::Data { writable: slot, .. } = &mut self.update.change {
                            *slot = writable;
                        } else {
                            self.update.change = Change::Data {
                                value: None,
                                writable,
                            };
                        }
                    }
                    Field::Get | Field::Set => {
                        let accessor = if let Value::Object(id) = value
                            && heap.kind(id)?.is_callable()
                        {
                            Some(id)
                        } else if matches!(value, Value::Undefined) {
                            None
                        } else {
                            // An invalid get field prevents reading set.
                            return Ok(Read::Invalid);
                        };
                        match &mut self.update.change {
                            Change::Data { .. } => self.mixed = true,
                            Change::Accessor { set, .. } => *set = Some(accessor),
                            Change::Generic => {
                                self.update.change = if self.field == Field::Get {
                                    Change::Accessor {
                                        get: Some(accessor),
                                        set: None,
                                    }
                                } else {
                                    Change::Accessor {
                                        get: None,
                                        set: Some(accessor),
                                    }
                                };
                            }
                        }
                    }
                }
            }
            self.field = match self.field {
                Field::Enumerable => Field::Configurable,
                Field::Configurable => Field::Value,
                Field::Value => Field::Writable,
                Field::Writable => Field::Get,
                Field::Get => Field::Set,
                Field::Set => {
                    budget.check(host)?;
                    // Reject mixed properties only after observing both accessors.
                    if self.mixed {
                        return Ok(Read::Invalid);
                    }
                    return Ok(Read::Complete(self.update));
                }
            };
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Ordinary,
    Has,
    Get,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Field {
    Enumerable,
    Configurable,
    Value,
    Writable,
    Get,
    Set,
}

impl Field {
    fn name(self, units: &mut [u16]) -> Option<&[u16]> {
        let name = match self {
            Self::Enumerable => "enumerable",
            Self::Configurable => "configurable",
            Self::Value => "value",
            Self::Writable => "writable",
            Self::Get => "get",
            Self::Set => "set",
        };
        let dest = units.get_mut(..name.len())?;
        for (unit, byte) in dest.iter_mut().zip(name.bytes()) {
            *unit = u16::from(byte);
        }
        Some(dest)
    }
}

pub fn read<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    object: ObjectId,
) -> Result<Read, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    heap.check_value(Value::Object(object))?;
    Resume {
        object,
        field: Field::Enumerable,
        phase: Phase::Ordinary,
        update: Partial::default(),
        mixed: false,
    }
    .advance(host, budget, heap, None)
}
