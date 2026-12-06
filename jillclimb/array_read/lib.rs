//! Indexed reads for array methods. A sparse traversal performs `HasProperty`
//! before Get. Both operations can suspend on an exotic prototype.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use access::{Get, Selection};
use call::{Arguments, BuiltinStep, CallStep};
use heap::{Heap, HeapHost, PropertyRead};
use policy::{Budget, Fault};
use value::{ObjectId, Value};

#[derive(Clone, Copy, Debug)]
pub enum Mode {
    Sparse,
    Dense,
}

#[derive(Clone, Copy, Debug)]
pub enum Step {
    Absent,
    Value(Value),
    Invoke(CallStep<Resume>),
}

/// The caller retains the original receiver and index across either
/// request. A successful presence test must be followed by a fresh Get.
#[derive(Clone, Copy, Debug)]
pub enum Resume {
    Has,
    Get,
}

impl Resume {
    pub async fn resume<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        object: ObjectId,
        index: usize,
        value: Value,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.check(host)?;
        heap.check_value(value)?;
        match self {
            Self::Get => Ok(Step::Value(value)),
            Self::Has => {
                let Value::Boolean(present) = value else {
                    return Err(Fault::InvalidState);
                };
                if !present {
                    return Ok(Step::Absent);
                }
                pin!(begin(host, budget, heap, object, index, Mode::Dense)).await
            }
        }
    }
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    index: usize,
    mode: Mode,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let mut digits = [0; 20];
    let units = heap::index_units(index, &mut digits).ok_or(Fault::InvalidState)?;
    if matches!(mode, Mode::Sparse) {
        // With no exotic object on the path, an ordinary descriptor
        // supplies both presence and value with no intervening effect.
        let owner = match access::select_named(host, budget, heap, object, units)? {
            Selection::Namespace(PropertyRead::Uninitialized) => {
                return Ok(Step::Invoke(CallStep::Complete(BuiltinStep::Error(
                    call::ErrorKind::Reference,
                ))));
            }
            Selection::Absent | Selection::Namespace(PropertyRead::Absent) => {
                return Ok(Step::Absent);
            }
            Selection::Own(desc) | Selection::Namespace(PropertyRead::Present(desc)) => {
                return Ok(match Get::from_descriptor(desc) {
                    Get::Value(value) => Step::Value(value),
                    Get::Getter(callee) => Step::Invoke(CallStep::Call {
                        callee,
                        receiver: Value::Object(object),
                        args: Arguments::None,
                        resume: Resume::Get,
                    }),
                });
            }
            Selection::Proxy(id) | Selection::Indexed(id, _) => id,
        };
        let check = pin!(proxy_trap::has_named(host, budget, heap, owner, units)).await?;
        let CallStep::Complete(BuiltinStep::Return(present)) = check else {
            return Ok(Step::Invoke(check.map_resume(|()| Resume::Has)));
        };
        let Value::Boolean(present) = present else {
            return Err(Fault::InvalidState);
        };
        if !present {
            return Ok(Step::Absent);
        }
    }
    let read = pin!(proxy_trap::read_named(host, budget, heap, object, units)).await?;
    if let CallStep::Complete(BuiltinStep::Return(value)) = read {
        Ok(Step::Value(value))
    } else {
        Ok(Step::Invoke(read.map_resume(|()| Resume::Get)))
    }
}
