//! Heap operations for iteration and explicit resource management.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use bigint_store::{BigIntHost, BigInts};
use heap::{Heap, HeapHost};
use policy::{Budget, Fault};
use value::{ObjectId, Value};

/// Each operation computes one value. Keep these futures out of the
/// main heap instruction dispatcher's native poll frame.
pub enum Operation {
    ForInStart(Value),
    ForInNext(Value),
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
                return pin!(enumerate::start(host, budget, heap, value)).await;
            }
            Self::ForInNext(cursor) => {
                return pin!(enumerate::next(host, budget, heap, cursor)).await;
            }
            Self::AsyncFromSync(iterator, next) => {
                pin!(async_iterator::wrap(host, budget, heap, iterator, next)).await?
            }
            Self::DisposeResult(result) => {
                if let Err(Value::BigInt(id)) = result {
                    integers.get(id)?;
                }
                pin!(promise_objects::completed(host, budget, heap, result)).await?
            }
            Self::SuppressedError(error, suppressed) => {
                pin!(error_object::suppressed(
                    host, budget, heap, error, suppressed
                ))
                .await?
            }
        };
        Ok(Value::Object(object))
    }
}
