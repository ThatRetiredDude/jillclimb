//! Successive named property reads after ECMAScript `ToObject`.
#![forbid(unsafe_code)]
#![no_std]

use core::pin::pin;

use access::Get;
use heap::{Heap, HeapHost};
use policy::{Budget, Fault};
use value::{ObjectId, Value};

/// A primitive wrapper has no observable identity until a getter receives
/// it. From that point on, all reads use the same object, including any
/// changes the getter made to its properties or prototype.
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

    /// The receiver of every getter returned by `lookup` is an object.
    pub const fn value(self) -> Value {
        self.0
    }

    /// Preserve absence separately from a property whose value is undefined.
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
        budget.check(host)?;
        if let Value::Object(object) = self.0 {
            return access::lookup_named(host, budget, heap, object, name);
        }
        heap.check_value(self.0)?;
        pin!(heap.reserve(host, budget, 1, 0)).await?;
        let mut batch = heap.batch();
        let object = to_object::to_object_in(host, budget, &mut batch, self.0)?
            .ok_or(Fault::InvalidState)?;
        let got = access::lookup_named(host, budget, &batch, object, name)?;
        budget.check(host)?;
        if let Some(Get::Getter(_)) = got {
            batch.commit();
            self.0 = Value::Object(object);
        }
        Ok(got)
    }
}

impl From<ObjectId> for Receiver {
    fn from(object: ObjectId) -> Self {
        Self(Value::Object(object))
    }
}
