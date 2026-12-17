//! `Iterator.from`, wrapped synchronous iterators and `Symbol.dispose`.
#![no_std]

use core::pin::pin;

use jillclimb_call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::{Intrinsic, IteratorField, IteratorMethod};
use jillclimb_iterator_record::{Checked, Progress, Record, Strings};
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::{ObjectId, Value};

const TYPE_ERROR: Step = Step::Complete(BuiltinStep::Error(ErrorKind::Type));
type Step = CallStep<Resume>;

#[derive(Clone, Copy, Debug)]
pub struct Resume(Next);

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
        let value = match result {
            Ok(value) => value,
            Err(v) => return Ok(Step::Complete(BuiltinStep::Throw(v))),
        };
        match self.0 {
            Next::Acquire(next) => {
                let item = next.check(host, budget, heap, Ok(value))?;
                pin!(acquire(host, budget, heap, item)).await
            }
            Next::Instance(record, next) => {
                let step = pin!(jillclimb_instanceof::resume(
                    host,
                    budget,
                    heap,
                    next,
                    Ok(value)
                ))
                .await?;
                pin!(instance(host, budget, heap, record, step)).await
            }
            Next::ReturnMethod(receiver, mode) => {
                pin!(mode.apply(host, budget, heap, receiver, value)).await
            }
            Next::Forward => Ok(returned(value)),
            Next::Disposed => Ok(returned(Value::Undefined)),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Next {
    Acquire(jillclimb_iterator_record::Resume),
    Instance(Record, jillclimb_instanceof::Resume),
    ReturnMethod(Value, Return),
    Forward,
    Disposed,
}

#[derive(Clone, Copy, Debug)]
enum Return {
    Wrapped,
    Dispose,
}

impl Return {
    async fn apply<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        receiver: Value,
        method: Value,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if matches!(method, Value::Undefined | Value::Null) {
            if let Self::Dispose = self {
                return Ok(returned(Value::Undefined));
            }
            pin!(heap.reserve(
                host,
                budget,
                jillclimb_iterator_result::SLOTS,
                jillclimb_iterator_result::UNITS
            ))
            .await?;
            let result =
                jillclimb_iterator_result::create(host, budget, heap, Value::Undefined, true)?;
            return Ok(returned(Value::Object(result)));
        }
        if let Value::Object(callee) = method
            && heap.kind(callee)?.is_callable()
        {
            let next = match self {
                Self::Wrapped => Next::Forward,
                Self::Dispose => Next::Disposed,
            };
            return Ok(request(callee, receiver, next));
        }
        Ok(TYPE_ERROR)
    }
}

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
    if method == IteratorMethod::From {
        let item = pin!(Record::input(
            host,
            budget,
            heap,
            call.arg(0),
            Strings::Iterate
        ))
        .await?;
        return pin!(acquire(host, budget, heap, item)).await;
    }
    let (receiver, mode) = if method == IteratorMethod::Dispose {
        (call.receiver, Return::Dispose)
    } else {
        let Value::Object(id) = call.receiver else {
            return Ok(TYPE_ERROR);
        };
        let ObjectKind::WrappedIterator { iterator, next } = heap.kind(id)? else {
            return Ok(TYPE_ERROR);
        };
        let receiver = Value::Object(iterator);
        if method == IteratorMethod::WrapNext {
            // Forward the cached method's exact result, even a primitive.
            if let Some(callee) = next
                && heap.kind(callee)?.is_callable()
            {
                return Ok(request(callee, receiver, Next::Forward));
            }
            return Ok(TYPE_ERROR);
        }
        (receiver, Return::Wrapped)
    };
    let step = pin!(jillclimb_proxy_trap::read_named_v(
        host,
        budget,
        heap,
        receiver,
        IteratorField::Return.units()
    ))
    .await?;
    if let CallStep::Complete(BuiltinStep::Return(method)) = step {
        return pin!(mode.apply(host, budget, heap, receiver, method)).await;
    }
    Ok(step.map_resume(|()| Resume(Next::ReturnMethod(receiver, mode))))
}

async fn acquire<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    progress: Checked,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let record = match pin!(progress.report(host, budget, heap)).await? {
        Progress::Opened(record) => record,
        Progress::Step(step) => return Ok(step.map_resume(|r| Resume(Next::Acquire(r)))),
        Progress::Done | Progress::Value(_) => return Err(Fault::InvalidState),
    };
    // Read next before the prototype check, even if the result will
    // be the original iterator. Ignore overrides of @@hasInstance.
    let constructor = Value::Object(heap.intrinsic(Intrinsic::Iterator)?);
    let step = pin!(jillclimb_instanceof::ordinary(
        host,
        budget,
        heap,
        constructor,
        Value::Object(record.iterator()),
    ))
    .await?;
    pin!(instance(host, budget, heap, record, step)).await
}

async fn instance<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    record: Record,
    step: CallStep<jillclimb_instanceof::Resume>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let CallStep::Complete(BuiltinStep::Return(value)) = step else {
        return Ok(step.map_resume(|r| Resume(Next::Instance(record, r))));
    };
    let Value::Boolean(reuse) = value else {
        return Err(Fault::InvalidState);
    };
    let iterator = record.iterator();
    if reuse {
        return Ok(returned(Value::Object(iterator)));
    }
    let prototype = heap.intrinsic(Intrinsic::WrapForValidIteratorPrototype)?;
    let kind = ObjectKind::WrappedIterator {
        iterator,
        next: record.next_method(),
    };
    pin!(heap.reserve(host, budget, 1, 0)).await?;
    let object = heap.create_object(host, budget, kind, Some(prototype))?;
    Ok(returned(Value::Object(object)))
}

const fn request(callee: ObjectId, receiver: Value, next: Next) -> Step {
    Step::Call {
        callee,
        receiver,
        args: Arguments::None,
        resume: Resume(next),
    }
}

const fn returned(value: Value) -> Step {
    Step::Complete(BuiltinStep::Return(value))
}
