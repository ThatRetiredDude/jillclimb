//! Resumable ECMAScript `ToPropertyDescriptor` for ordinary property lookup.
#![no_std]
#![forbid(unsafe_code)]

use access::{Get, lookup_named};
use coerce::to_boolean;
use heap::{Heap, HeapHost};
use policy::{Budget, Fault};
use property::{Change, Partial};
use value::{ObjectId, Value};

#[derive(Clone, Copy, Debug)]
pub enum Read {
    Complete(Partial),
    Invalid,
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
    update: Partial,
    mixed: bool,
}

impl Resume {
    /// Continue with a getter's normal return. The caller propagates a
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
            let value = if let Some(value) = returned.take() {
                Some(value)
            } else {
                let name: &[u16] = match self.field {
                    Field::Enumerable => &b"enumerable".map(u16::from),
                    Field::Configurable => &b"configurable".map(u16::from),
                    Field::Value => &b"value".map(u16::from),
                    Field::Writable => &b"writable".map(u16::from),
                    Field::Get => &b"get".map(u16::from),
                    Field::Set => &b"set".map(u16::from),
                };
                match lookup_named(host, budget, heap, self.object, name)? {
                    None => None,
                    Some(Get::Value(value)) => Some(value),
                    Some(Get::Getter(callee)) => {
                        return Ok(Read::Getter {
                            callee,
                            receiver: self.object,
                            resume: self,
                        });
                    }
                }
            };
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Field {
    Enumerable,
    Configurable,
    Value,
    Writable,
    Get,
    Set,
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
        update: Partial::default(),
        mixed: false,
    }
    .advance(host, budget, heap, None)
}
