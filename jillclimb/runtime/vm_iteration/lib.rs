//! Heap operations for iteration and explicit resource management.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::{ObjectId, Value};

/// Each operation computes one value. Keep these futures out of the
/// main heap instruction dispatcher's native poll frame.
pub enum Operation {
    ForInStart(Value),
    AsyncFromSync(ObjectId, Value),
    DisposeResult(Result<(), Value>),
    SuppressedError(Value, Value),
}

impl Operation {
    pub async fn run<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        integers: &BigInts<H>,
    ) -> Result<Value, Fault<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        let object = match self {
            Self::ForInStart(value) => {
                return pin!(jillclimb_enumerate::start(host, budget, heap, value)).await;
            }
            Self::AsyncFromSync(iterator, next) => {
                pin!(jillclimb_async_iterator::wrap(
                    host, budget, heap, iterator, next
                ))
                .await?
            }
            Self::DisposeResult(result) => {
                if let Err(Value::BigInt(id)) = result {
                    integers.get(id)?;
                }
                pin!(jillclimb_promise_objects::completed(
                    host, budget, heap, result
                ))
                .await?
            }
            Self::SuppressedError(error, suppressed) => {
                pin!(jillclimb_error_object::suppressed(
                    host, budget, heap, error, suppressed
                ))
                .await?
            }
        };
        Ok(Value::Object(object))
    }
}
