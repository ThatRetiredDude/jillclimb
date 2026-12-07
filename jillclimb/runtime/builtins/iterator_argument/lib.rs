//! Eager and lazy Iterator methods validate callbacks before reading next.
#![no_std]

use core::pin::pin;

use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::{ObjectId, Value};

/// The specified parameter identifies the failure without inspecting or
/// coercing the rejected argument.
pub enum Role {
    Predicate,
    Mapper,
    Procedure,
    Reducer,
}

impl Role {
    pub async fn read<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        argument: Value,
    ) -> Result<Callback, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if let Value::Object(id) = argument
            && heap.kind(id)?.is_callable()
        {
            return Ok(Callback::Callable(id));
        }
        let detail = match self {
            Self::Predicate => "predicate is not a function",
            Self::Mapper => "mapper is not a function",
            Self::Procedure => "procedure is not a function",
            Self::Reducer => "reducer is not a function",
        };
        let id = pin!(jillclimb_error_object::type_error(
            host, budget, heap, detail
        ))
        .await?;
        Ok(Callback::Rejected(id))
    }
}

/// A rejected callback closes the iterator with this fresh error. Storage,
/// cancellation and quota errors always bypass guest close operations.
pub enum Callback {
    Callable(ObjectId),
    Rejected(ObjectId),
}
