//! Successive named property reads after ECMAScript `ToObject`.
#![forbid(unsafe_code)]
#![no_std]

use core::pin::pin;

use access::{Get, Selection};
use call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use heap::{Heap, HeapHost, PropertyRead};
use policy::{Budget, Fault};
use value::{ObjectId, Value};

/// A primitive wrapper has no observable identity until a getter or a
/// proxy receives it. Subsequent reads retain that identity and observe
/// changes to its properties and prototype.
#[derive(Clone, Copy, Debug)]
pub struct Receiver(Value);

impl Receiver {
    pub const fn new(value: Value) -> Option<Self> {
        if matches!(value, Value::Undefined | Value::Null) {
            None
        } else {
            Some(Self(value))
        }
    }

    /// The original value or its wrapper once a read exposed the object.
    pub const fn value(self) -> Value {
        self.0
    }

    /// Read a property after `ToObject`, including inherited interceptors.
    pub async fn get<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        name: &[u16],
    ) -> Result<CallStep<()>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if let Value::Object(target) = self.0 {
            return pin!(proxy_trap::read_named(host, budget, heap, target, name)).await;
        }
        let selection = pin!(self.select(host, budget, heap, name)).await?;
        let get = match selection {
            Selection::Namespace(PropertyRead::Uninitialized) => {
                return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Reference)));
            }
            Selection::Absent | Selection::Namespace(PropertyRead::Absent) => {
                Get::Value(Value::Undefined)
            }
            Selection::Own(property) | Selection::Namespace(PropertyRead::Present(property)) => {
                Get::from_descriptor(property)
            }
            Selection::Proxy(owner) | Selection::Indexed(owner, _) => {
                return pin!(self.intercepted(host, budget, heap, owner, name)).await;
            }
        };
        Ok(match get {
            Get::Value(value) => CallStep::Complete(BuiltinStep::Return(value)),
            Get::Getter(callee) => CallStep::Call {
                callee,
                receiver: self.0,
                args: Arguments::None,
                resume: (),
            },
        })
    }

    /// Test presence without invoking a getter. An inherited Has trap
    /// never receives the original wrapper, so it can remain private.
    pub async fn has<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        name: &[u16],
    ) -> Result<CallStep<()>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let target = if let Value::Object(id) = self.0 {
            id
        } else {
            heap.check_value(self.0)?;
            let selection = pin!(access::select_named_v(host, budget, heap, self.0, name))
                .await?
                .ok_or(Fault::InvalidState)?;
            match selection {
                Selection::Namespace(property) => {
                    return Ok(CallStep::Complete(BuiltinStep::Return(Value::Boolean(
                        property.is_present(),
                    ))));
                }
                Selection::Absent | Selection::Own(_) => {
                    let present = matches!(selection, Selection::Own(_));
                    return Ok(CallStep::Complete(BuiltinStep::Return(Value::Boolean(
                        present,
                    ))));
                }
                Selection::Proxy(owner) | Selection::Indexed(owner, _) => owner,
            }
        };
        pin!(proxy_trap::has_named(host, budget, heap, target, name)).await
    }

    /// For ordinary properties, distinguish absence from undefined.
    pub async fn lookup<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        name: &[u16],
    ) -> Result<Option<Get>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match pin!(self.select(host, budget, heap, name)).await? {
            Selection::Absent | Selection::Namespace(PropertyRead::Absent) => Ok(None),
            Selection::Own(property) | Selection::Namespace(PropertyRead::Present(property)) => {
                Ok(Some(Get::from_descriptor(property)))
            }
            Selection::Namespace(PropertyRead::Uninitialized)
            | Selection::Proxy(_)
            | Selection::Indexed(..) => Err(Fault::Unsupported),
        }
    }

    async fn select<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        name: &[u16],
    ) -> Result<Selection, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.check(host)?;
        if let Value::Object(object) = self.0 {
            return access::select_named(host, budget, heap, object, name);
        }
        heap.check_value(self.0)?;
        pin!(heap.reserve(host, budget, 1, 0)).await?;
        let mut batch = heap.batch();
        let object = to_object::to_object_in(host, budget, &mut batch, self.0)?
            .ok_or(Fault::InvalidState)?;
        let got = access::select_named(host, budget, &batch, object, name)?;
        budget.check(host)?;
        if let Selection::Own(property) = got
            && matches!(Get::from_descriptor(property), Get::Getter(_))
        {
            batch.commit();
            self.0 = Value::Object(object);
        }
        Ok(got)
    }

    /// Only an intercepted name may require new string storage. The
    /// temporary primitive box has already been discarded by `select`.
    async fn intercepted<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        owner: ObjectId,
        name: &[u16],
    ) -> Result<CallStep<()>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let (slots, units) = if heap.find(host, budget, name)?.is_none() {
            (2, name.len())
        } else {
            (1, 0)
        };
        pin!(heap.reserve(host, budget, slots, units)).await?;
        let mut batch = heap.batch();
        let wrapper = to_object::to_object_in(host, budget, &mut batch, self.0)?
            .ok_or(Fault::InvalidState)?;
        let receiver = Value::Object(wrapper);
        let step = pin!(proxy_trap::read_named_as(
            host, budget, &mut batch, owner, name, receiver
        ))
        .await?;
        budget.check(host)?;
        if !matches!(step, CallStep::Complete(_)) {
            batch.commit();
            self.0 = receiver;
        }
        Ok(step)
    }
}

impl From<ObjectId> for Receiver {
    fn from(object: ObjectId) -> Self {
        Self(Value::Object(object))
    }
}
