//! Resumable ECMAScript `ToPropertyDescriptor`.
#![no_std]

use core::pin::pin;

use jillclimb_access::{Get, Selection, select_named};
use jillclimb_call::CallStep;
use jillclimb_coerce::to_boolean;
use jillclimb_heap::{Heap, HeapHost, PendingGetter, PropertyRead};
use jillclimb_policy::{Budget, Fault};
use jillclimb_property::{Change, Partial};
use jillclimb_proxy_trap::Reflect;
use jillclimb_value::{ObjectId, PropertyKey, Value};

#[derive(Clone, Copy, Debug)]
pub enum Read {
    Complete(Partial),
    Invalid,
    Intercept(Intercept),
    Getter {
        callee: ObjectId,
        receiver: ObjectId,
        resume: Resume,
    },
}

/// Continuation for a getter or a dispatched internal method.
/// A continuation cannot issue an interception request.
/// Checked by `//tests/suites/descriptor_value:descriptor_clients`.
#[derive(Clone, Copy, Debug)]
pub struct Resume(PendingGetter<Fields<Method>>);

impl Resume {
    /// Admit a reply before its caller charges fuel or propagates a throw.
    pub fn check<H>(&self, heap: &Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.0.enter(heap)?;
        Ok(())
    }

    /// Continue with a normal return. The caller propagates a
    /// throw without resuming the read or changing the target property.
    pub fn read<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        returned: Value,
    ) -> Result<Read, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let fields = self.0.enter(heap)?;
        budget.check(host)?;
        heap.check_value(returned)?;
        let value = match (fields.method, returned) {
            (Method::Has, Value::Boolean(true)) => {
                return Ok(Read::Intercept(Intercept(Self(
                    heap.suspend_getter(fields.with_method(Method::Get))?,
                ))));
            }
            (Method::Has, Value::Boolean(false)) => None,
            (Method::Has, _) => return Err(Fault::InvalidState),
            (Method::Get, value) => Some(value),
        };
        fields
            .with_method(())
            .advance(host, budget, heap, Next::Returned(value))
    }
}

/// A pending request cannot be resumed until dispatched.
#[derive(Clone, Copy, Debug)]
pub struct Intercept(Resume);

impl Intercept {
    /// A has trap can alter the chain before the subsequent Get. Both
    /// operations must start at the original attributes object.
    pub async fn intercept<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut units = [0; "configurable".len()];
        let Resume(pending) = self.0;
        let fields = pending.enter(heap)?;
        let name = fields.field.name(&mut units).ok_or(Fault::InvalidState)?;
        let request = |heap: &Heap<H>, key| {
            let key = PropertyKey::String(key).into();
            let method = match fields.method {
                Method::Has => Reflect::Has(key),
                Method::Get => Reflect::Get {
                    key,
                    receiver: None,
                },
            };
            jillclimb_proxy_trap::reflect(heap, fields.object, method, self.0)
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
}

/// Only fields already observed are retained. A getter can change a later
/// field on the object or anywhere along its prototype chain.
#[derive(Clone, Copy, Debug)]
struct Fields<M> {
    method: M,
    object: ObjectId,
    field: Field,
    configurable: Option<bool>,
    enumerable: Option<bool>,
}

impl<M> Fields<M> {
    fn with_method<N>(self, method: N) -> Fields<N> {
        Fields {
            method,
            object: self.object,
            field: self.field,
            configurable: self.configurable,
            enumerable: self.enumerable,
        }
    }
}

impl Fields<()> {
    fn advance<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        mut next: Next,
    ) -> Result<Read, Fault<H::Error>>
    where
        H: HeapHost,
    {
        loop {
            let value = match core::mem::replace(&mut next, Next::Lookup) {
                Next::Returned(value) => value,
                Next::Lookup => {
                    let mut units = [0; "configurable".len()];
                    let name = self.field.name(&mut units).ok_or(Fault::InvalidState)?;
                    match select_named(host, budget, heap, self.object, name)? {
                        Selection::Absent | Selection::Namespace(PropertyRead::Absent) => None,
                        Selection::Indexed(..) => return Err(Fault::InvalidState),
                        Selection::Proxy(_) | Selection::Namespace(PropertyRead::Uninitialized) => {
                            return Ok(Read::Intercept(Intercept(Resume(
                                heap.suspend_getter(self.with_method(Method::Has))?,
                            ))));
                        }
                        Selection::Own(desc)
                        | Selection::Namespace(PropertyRead::Present(desc)) => {
                            match Get::from_descriptor(desc) {
                                Get::Value(value) => Some(value),
                                Get::Getter(callee) => {
                                    return Ok(Read::Getter {
                                        callee,
                                        receiver: self.object,
                                        resume: Resume(
                                            heap.suspend_getter(self.with_method(Method::Get))?,
                                        ),
                                    });
                                }
                            }
                        }
                    }
                }
            };
            self.field = match self.field {
                Field::Enumerable => {
                    self.enumerable = value.map(|v| to_boolean(heap, v)).transpose()?;
                    Field::Configurable
                }
                Field::Configurable => {
                    self.configurable = value.map(|v| to_boolean(heap, v)).transpose()?;
                    Field::Value
                }
                Field::Value => Field::Writable(value),
                Field::Writable(data) => Field::Accessor(AccessorField::Get {
                    value: data,
                    writable: value.map(|v| to_boolean(heap, v)).transpose()?,
                }),
                Field::Accessor(field) => {
                    let accessor = match value {
                        None => None,
                        Some(Value::Undefined) => Some(Accessor(None)),
                        Some(Value::Object(id)) if heap.kind(id)?.is_callable() => {
                            Some(Accessor(Some(id)))
                        }
                        // An invalid get field prevents reading set.
                        Some(_) => return Ok(Read::Invalid),
                    };
                    let change = match (field, accessor) {
                        (AccessorField::Get { value, writable }, get) => {
                            self.field = Field::Accessor(match (value, writable, get) {
                                (value, writable, None) => AccessorField::Set(value, writable),
                                (None, None, Some(get)) => AccessorField::SetWithGetter(get),
                                (_, _, Some(_)) => AccessorField::Mixed,
                            });
                            continue;
                        }
                        (AccessorField::Set(None, None), None) => Some(Change::Generic),
                        (AccessorField::Set(Some(value), writable), None) => {
                            Some(Change::Data { value, writable })
                        }
                        (AccessorField::Set(None, Some(flag)), None) => {
                            Some(Change::Writable(flag))
                        }
                        (AccessorField::Set(None, None), Some(Accessor(set))) => {
                            Some(Change::Setter(set))
                        }
                        (AccessorField::SetWithGetter(Accessor(get)), None) => {
                            Some(Change::Getter(get))
                        }
                        (AccessorField::SetWithGetter(Accessor(get)), Some(Accessor(set))) => {
                            Some(Change::Accessors { get, set })
                        }
                        (AccessorField::Mixed, _) | (AccessorField::Set(..), Some(_)) => None,
                    };
                    budget.check(host)?;
                    let Some(change) = change else {
                        return Ok(Read::Invalid);
                    };
                    return Ok(Read::Complete(Partial {
                        configurable: self.configurable,
                        enumerable: self.enumerable,
                        change,
                    }));
                }
            };
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Method {
    Has,
    Get,
}

#[derive(Clone, Copy, Debug)]
enum Field {
    Enumerable,
    Configurable,
    Value,
    Writable(Option<Value>),
    Accessor(AccessorField),
}

impl Field {
    fn name(self, units: &mut [u16]) -> Option<&[u16]> {
        let name = match self {
            Self::Enumerable => "enumerable",
            Self::Configurable => "configurable",
            Self::Value => "value",
            Self::Writable(_) => "writable",
            Self::Accessor(AccessorField::Get { .. }) => "get",
            Self::Accessor(
                AccessorField::Set(..) | AccessorField::SetWithGetter(_) | AccessorField::Mixed,
            ) => "set",
        };
        let dest = units.get_mut(..name.len())?;
        for (unit, byte) in dest.iter_mut().zip(name.bytes()) {
            *unit = u16::from(byte);
        }
        Some(dest)
    }
}

#[derive(Clone, Copy, Debug)]
enum AccessorField {
    Get {
        value: Option<Value>,
        writable: Option<bool>,
    },
    Set(Option<Value>, Option<bool>),
    SetWithGetter(Accessor),
    /// Even when get conflicts with a data field, set must still be observed.
    /// Neither conflicting payload is needed across that call.
    Mixed,
}

enum Next {
    Lookup,
    Returned(Option<Value>),
}

#[derive(Clone, Copy, Debug)]
struct Accessor(Option<ObjectId>);

pub fn read<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
) -> Result<Read, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    heap.check_value(Value::Object(object))?;
    Fields {
        method: (),
        object,
        field: Field::Enumerable,
        configurable: None,
        enumerable: None,
    }
    .advance(host, budget, heap, Next::Lookup)
}
