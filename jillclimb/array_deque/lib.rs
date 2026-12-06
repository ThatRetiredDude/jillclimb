//! ECMA-262 push, pop, shift and unshift on array-like objects.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use access::Get;
use array_write::Set;
use call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind};
use heap::{Heap, HeapHost};
use length::Length;
use policy::{Budget, Fault, Resource};
use value::{ObjectId, Value};

const TYPE_ERROR: Step = Step::Complete(BuiltinStep::Error(ErrorKind::Type));

type Step = CallStep<Resume>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Method {
    Push,
    Pop,
    Shift,
    Unshift,
}

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Length(Method, ObjectId, array_length::Resume),
    Getter(Edit),
    Setter(Edit),
}

#[derive(Clone, Copy, Debug)]
struct Edit {
    object: ObjectId,
    length: Length,
    result: Value,
    next: Next,
}

impl Edit {
    fn new(object: ObjectId, method: Method, length: Length, items: usize) -> Option<Self> {
        let old = length.get();
        let (length, result, next) = match method {
            Method::Pop | Method::Shift if old == 0 => (length, Value::Undefined, Next::Length),
            Method::Pop | Method::Shift => {
                let length = Length::new(old.checked_sub(1)?)?;
                let shift = method == Method::Shift;
                (length, Value::Undefined, Next::First { shift })
            }
            Method::Push | Method::Unshift => {
                let length = Length::new(old.checked_add(items)?)?;
                let next = if items == 0 {
                    Next::Length
                } else if method == Method::Push {
                    Next::Add {
                        start: old,
                        item: 0,
                    }
                } else if old == 0 {
                    Next::Add { start: 0, item: 0 }
                } else {
                    Next::MoveUp(old.checked_sub(1)?)
                };
                (length, Value::Number(length.number()), next)
            }
        };
        Some(Self {
            object,
            length,
            result,
            next,
        })
    }

    /// Capture each source only at its turn. A setter resumes after the
    /// write. A getter resumes at the same index with its returned value.
    async fn apply<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        args: &[Value],
        mut returned: Option<Value>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        loop {
            budget.charge(host, Resource::Fuel, 1)?;
            let len = self.length.get();
            let source = match self.next {
                Next::First { shift } => Some(if shift { 0 } else { len }),
                Next::MoveDown(k) | Next::MoveUp(k) => Some(k),
                Next::Add { .. } | Next::Delete | Next::Length | Next::Done => None,
            };
            let mut value = returned.take();
            if value.is_none()
                && let Some(index) = source
            {
                match access::indexed(host, budget, heap, self.object, index)? {
                    Some(Get::Getter(callee)) => {
                        return Ok(Step::Call {
                            callee,
                            receiver: Value::Object(self.object),
                            args: Arguments::None,
                            resume: Resume(Phase::Getter(self)),
                        });
                    }
                    Some(Get::Value(v)) => value = Some(v),
                    None => {}
                }
            }
            let target = match self.next {
                Next::First { shift } => {
                    self.result = value.unwrap_or(Value::Undefined);
                    self.next = if shift && len > 0 {
                        Next::MoveDown(1)
                    } else {
                        Next::Delete
                    };
                    continue;
                }
                Next::MoveDown(k) => {
                    self.next = if k == len {
                        Next::Delete
                    } else {
                        Next::MoveDown(k.checked_add(1).ok_or(Fault::Overflow)?)
                    };
                    k.checked_sub(1).ok_or(Fault::InvalidState)?
                }
                Next::MoveUp(k) => {
                    self.next = if let Some(n) = k.checked_sub(1) {
                        Next::MoveUp(n)
                    } else {
                        Next::Add { start: 0, item: 0 }
                    };
                    k.checked_add(args.len()).ok_or(Fault::Overflow)?
                }
                Next::Add { start, item } => {
                    let Some(&argument) = args.get(item) else {
                        self.next = Next::Length;
                        continue;
                    };
                    value = Some(argument);
                    self.next = Next::Add {
                        start,
                        item: item.checked_add(1).ok_or(Fault::Overflow)?,
                    };
                    start.checked_add(item).ok_or(Fault::Overflow)?
                }
                Next::Delete => {
                    self.next = Next::Length;
                    len
                }
                Next::Length => {
                    self.next = Next::Done;
                    let write = pin!(array_write::set_length(
                        host,
                        budget,
                        heap,
                        self.object,
                        self.length
                    ))
                    .await?;
                    if let Some(step) = self.written(write, Value::Number(self.length.number())) {
                        return Ok(step);
                    }
                    continue;
                }
                Next::Done => return Ok(Step::Complete(BuiltinStep::Return(self.result))),
            };
            if let Some(value) = value {
                let write = pin!(array_write::set(
                    host,
                    budget,
                    heap,
                    self.object,
                    target,
                    value
                ))
                .await?;
                if let Some(step) = self.written(write, value) {
                    return Ok(step);
                }
            } else if !array_write::delete(host, budget, heap, self.object, target)? {
                return Ok(TYPE_ERROR);
            }
        }
    }

    const fn written(self, write: Set, value: Value) -> Option<Step> {
        match write {
            Set::Written => None,
            Set::Error(error) => Some(Step::Complete(BuiltinStep::Error(error))),
            Set::Setter(callee) => Some(Step::Call {
                callee,
                receiver: Value::Object(self.object),
                args: Arguments::One(value),
                resume: Resume(Phase::Setter(self)),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Next {
    First { shift: bool },
    MoveDown(usize),
    MoveUp(usize),
    Add { start: usize, item: usize },
    Delete,
    Length,
    Done,
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: Method,
    call: Call<'_>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let Some(object) = pin!(to_object::to_object(host, budget, heap, call.receiver)).await? else {
        return Ok(TYPE_ERROR);
    };
    let step = pin!(array_length::begin(host, budget, heap, object)).await?;
    pin!(edit(host, budget, heap, object, method, call.args, step)).await
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    resume: Resume,
    call: Call<'_>,
    result: Result<Value, Value>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let value = match result {
        Ok(value) => value,
        Err(reason) => return Ok(Step::Complete(BuiltinStep::Throw(reason))),
    };
    match resume.0 {
        Phase::Length(method, object, state) => {
            let step = pin!(array_length::resume(host, budget, heap, state, Ok(value))).await?;
            pin!(edit(host, budget, heap, object, method, call.args, step)).await
        }
        Phase::Getter(state) => pin!(state.apply(host, budget, heap, call.args, Some(value))).await,
        Phase::Setter(state) => pin!(state.apply(host, budget, heap, call.args, None)).await,
    }
}

async fn edit<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    method: Method,
    args: &[Value],
    step: array_length::Step,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let length = match step {
        array_length::Step::Length(length) => length,
        array_length::Step::Invoke(next) => {
            return Ok(next.map_resume(|state| Resume(Phase::Length(method, object, state))));
        }
    };
    let Some(edit) = Edit::new(object, method, length, args.len()) else {
        return Ok(TYPE_ERROR);
    };
    pin!(edit.apply(host, budget, heap, args, None)).await
}
