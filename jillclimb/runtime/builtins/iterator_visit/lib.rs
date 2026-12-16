//! Synchronous consumers of `IteratorStepValue`. The VM invokes each
//! getter, next method and callback on the metered guest frame stack.
#![no_std]

use core::pin::pin;

use jillclimb_call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_error_object::Diagnostic;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_intrinsic::IteratorMethod;
use jillclimb_iterator_argument::{Callback, Count, Role};
use jillclimb_iterator_record::{Progress, Record};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_value::{ObjectId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);
type Step = CallStep<Resume>;

#[derive(Clone, Copy, Debug)]
pub struct Resume(State);

impl Resume {
    pub async fn resume<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        result: Result<Value, Value>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.charge(host, Resource::Fuel, 1)?;
        let mut cx = Context { host, budget, heap };
        match self.0 {
            State::Open(op, next) => {
                let item = next.resume(host, cx.budget, heap, result)?;
                cx.opened(op, item)
            }
            State::Read(visit, next) => match next.resume(host, cx.budget, heap, result)? {
                Progress::Value(value) => cx.value(visit, value),
                Progress::Done => {
                    let result = match visit.op.done() {
                        Ok(value) => BuiltinStep::Return(value),
                        Err(issue) => {
                            let id = pin!(issue.create(host, budget, heap)).await?;
                            BuiltinStep::Throw(Value::Object(id))
                        }
                    };
                    Ok(Step::Complete(result))
                }
                Progress::Step(step) => Ok(step.map_resume(|r| Self(State::Read(visit, r)))),
                Progress::Opened(_) => Err(Fault::InvalidState),
            },
            State::Callback(visit, value) => cx.callback(visit, value, result),
            State::Close(next) => next.resume(host, cx.budget, heap, result).map(closing),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum State {
    Open(Operation, jillclimb_iterator_record::Resume),
    Read(Visit, jillclimb_iterator_record::Resume),
    Callback(Visit, Value),
    Close(jillclimb_iterator_record::Closing),
}

#[derive(Clone, Copy, Debug)]
struct Visit {
    record: Record,
    op: Operation,
    // The specification uses binary64 addition, which stops at 2^53.
    index: f64,
}

#[derive(Clone, Copy, Debug)]
enum Operation {
    Every(ObjectId),
    Some(ObjectId),
    Find(ObjectId),
    ForEach(ObjectId),
    Reduce(ObjectId, Option<Value>),
    Includes(Value, Count),
}

impl Operation {
    const fn done(self) -> Result<Value, Diagnostic<'static>> {
        Ok(match self {
            Self::Every(_) => Value::Boolean(true),
            Self::Some(_) | Self::Includes(..) => Value::Boolean(false),
            Self::Find(_) | Self::ForEach(_) => Value::Undefined,
            Self::Reduce(_, Some(value)) => value,
            Self::Reduce(_, None) => {
                return Err(Diagnostic::Type(
                    "empty iterator: reduce needs an initial value",
                ));
            }
        })
    }
}

struct Context<'a, H>
where
    H: HeapHost,
{
    host: &'a H,
    budget: &'a mut Budget,
    heap: &'a Heap<H>,
}

impl<H> Context<'_, H>
where
    H: HeapHost,
{
    fn opened(&mut self, op: Operation, item: Progress) -> Result<Step, Fault<H::Error>> {
        match item {
            Progress::Opened(record) => self.read(Visit {
                record,
                op,
                index: 0.0,
            }),
            Progress::Step(step) => Ok(step.map_resume(|r| Resume(State::Open(op, r)))),
            Progress::Value(_) | Progress::Done => Err(Fault::InvalidState),
        }
    }

    fn read(&mut self, visit: Visit) -> Result<Step, Fault<H::Error>> {
        let Progress::Step(step) = visit.record.step(self.host, self.budget, self.heap)? else {
            return Err(Fault::InvalidState);
        };
        Ok(step.map_resume(|next| Resume(State::Read(visit, next))))
    }

    fn value(&mut self, mut visit: Visit, value: Value) -> Result<Step, Fault<H::Error>> {
        let index = Value::Number(visit.index);
        let (callee, args) = match visit.op {
            Operation::Includes(target, skip) => {
                if visit.index < skip.number() {
                    visit.index += 1.0;
                } else if target.same_value_zero(value) {
                    return self.close(
                        visit.record.iterator(),
                        BuiltinStep::Return(Value::Boolean(true)),
                    );
                }
                return self.read(visit);
            }
            Operation::Reduce(callee, None) => {
                visit.op = Operation::Reduce(callee, Some(value));
                visit.index = 1.0;
                return self.read(visit);
            }
            Operation::Reduce(callee, Some(accumulator)) => {
                (callee, Arguments::Three([accumulator, value, index]))
            }
            Operation::Every(callee)
            | Operation::Some(callee)
            | Operation::ForEach(callee)
            | Operation::Find(callee) => (callee, Arguments::Two([value, index])),
        };
        Ok(Step::Call {
            callee,
            receiver: Value::Undefined,
            args,
            resume: Resume(State::Callback(visit, value)),
        })
    }

    fn callback(
        &mut self,
        mut visit: Visit,
        value: Value,
        result: Result<Value, Value>,
    ) -> Result<Step, Fault<H::Error>> {
        let object = visit.record.iterator();
        let result = match result {
            Ok(result) => result,
            Err(reason) => return self.close(object, BuiltinStep::Throw(reason)),
        };
        let early = match visit.op {
            Operation::Every(_) if !jillclimb_coerce::to_boolean(self.heap, result)? => {
                Some(Value::Boolean(false))
            }
            Operation::Some(_) if jillclimb_coerce::to_boolean(self.heap, result)? => {
                Some(Value::Boolean(true))
            }
            Operation::Find(_) if jillclimb_coerce::to_boolean(self.heap, result)? => Some(value),
            Operation::Reduce(callback, _) => {
                visit.op = Operation::Reduce(callback, Some(result));
                None
            }
            Operation::Includes(..) => return Err(Fault::InvalidState),
            Operation::Every(_)
            | Operation::Some(_)
            | Operation::Find(_)
            | Operation::ForEach(_) => None,
        };
        if let Some(result) = early {
            return self.close(object, BuiltinStep::Return(result));
        }
        visit.index += 1.0;
        self.read(visit)
    }

    fn close(&mut self, iterator: ObjectId, result: BuiltinStep) -> Result<Step, Fault<H::Error>> {
        jillclimb_iterator_record::Closing::begin(
            self.host,
            self.budget,
            self.heap,
            iterator,
            result,
        )
        .map(closing)
    }
}

/// Validate the callback or skip count before reading next. A failed
/// argument check closes even an iterator whose next is missing.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: IteratorMethod,
    call: Call<'_>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge_fuel(host, 1).await?;
    let Value::Object(iterator) = call.receiver else {
        return Ok(Step::Complete(TYPE_ERROR));
    };
    let op = if method == IteratorMethod::Includes {
        match Count::skipped(call.arg(1)) {
            Ok(skip) => Ok(Operation::Includes(call.arg(0), skip)),
            Err(issue) => {
                let id = pin!(issue.create(host, budget, heap)).await?;
                Err(BuiltinStep::Throw(Value::Object(id)))
            }
        }
    } else {
        let role = if matches!(
            method,
            IteratorMethod::Every | IteratorMethod::Some | IteratorMethod::Find
        ) {
            Role::Predicate
        } else if method == IteratorMethod::ForEach {
            Role::Procedure
        } else if method == IteratorMethod::Reduce {
            Role::Reducer
        } else {
            return Err(Fault::InvalidState);
        };
        let argument = pin!(role.read(host, budget, heap, call.arg(0))).await?;
        match argument {
            Callback::Rejected(error) => Err(BuiltinStep::Throw(Value::Object(error))),
            Callback::Callable(callback) => Ok(if method == IteratorMethod::Every {
                Operation::Every(callback)
            } else if method == IteratorMethod::Some {
                Operation::Some(callback)
            } else if method == IteratorMethod::Find {
                Operation::Find(callback)
            } else if method == IteratorMethod::ForEach {
                Operation::ForEach(callback)
            } else {
                Operation::Reduce(callback, call.args.get(1).copied())
            }),
        }
    };
    let mut cx = Context { host, budget, heap };
    let op = match op {
        Ok(op) => op,
        Err(error) => return cx.close(iterator, error),
    };
    let first = Record::direct(host, cx.budget, heap, iterator)?;
    cx.opened(op, first)
}

fn closing(step: CallStep<jillclimb_iterator_record::Closing>) -> Step {
    step.map_resume(|next| Resume(State::Close(next)))
}
