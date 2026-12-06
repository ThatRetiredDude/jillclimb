//! Array construction, inspection and indexed search.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use array_search::Method;
use array_species::{array_create, array_from_values};
use call::{BuiltinStep, Call, CallStep, ErrorKind};
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::{ArrayMethod, Builtin, Intrinsic};
use length::array_length;
use policy::{Budget, Fault, Resource};
use value::{ObjectId, Value};

// Poll into one result slot to bound the size of the native frame.
macro_rules! invoke {
    ($family:ident, $handler:expr) => {{
        let mut output = Err(Fault::InvalidState);
        pin!(call::wrap(
            pin!($handler),
            |r| Resume(Phase::$family(r)),
            &mut output
        ))
        .await;
        output
    }};
}

const TYPE_ERROR: Step = Step::Complete(BuiltinStep::Error(ErrorKind::Type));
const RANGE_ERROR: Step = Step::Complete(BuiltinStep::Error(ErrorKind::Range));

type Step = CallStep<Resume>;

/// State across an observable property read or numeric conversion.
#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Prototype(ObjectId),
    Concat(array_concat::Resume),
    Deque(array_deque::Resume),
    Edit(array_edit::Resume),
    Slice(array_slice::Resume),
    Splice(array_splice::Resume),
    Search(array_search::Resume),
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: ArrayMethod,
    call: Call<'_>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    if call.new_target.is_some() && method != ArrayMethod::Constructor {
        return Ok(TYPE_ERROR);
    }
    let method = match method {
        ArrayMethod::Constructor => {
            let target = if let Some(target) = call.new_target {
                target
            } else {
                heap.intrinsic(Intrinsic::Array)?
            };
            let step = pin!(constructor_prototype::begin(
                host,
                budget,
                heap,
                target,
                Intrinsic::ArrayPrototype
            ))
            .await?;
            let prototype = match step {
                constructor_prototype::Step::Ready(id) => id,
                constructor_prototype::Step::Invoke(step) => {
                    return Ok(step.map_resume(|()| Resume(Phase::Prototype(target))));
                }
            };
            return pin!(construct(host, budget, heap, call, prototype)).await;
        }
        ArrayMethod::IsArray => {
            let Some(array) = array_like::is_array(host, budget, heap, call.arg(0))? else {
                return Ok(TYPE_ERROR);
            };
            return Ok(returned(Value::Boolean(array)));
        }
        ArrayMethod::Species => return Ok(returned(call.receiver)),
        ArrayMethod::Of => {
            if let Value::Object(id) = call.receiver {
                let kind = heap.kind(id)?;
                if kind.is_callable()
                    && !matches!(kind,ObjectKind::Builtin(f) if !f.is_constructor() || f==Builtin::Array(ArrayMethod::Constructor))
                    && !matches!(kind, ObjectKind::PromiseFunction(_))
                {
                    // TODO(anp) construct the custom receiver once the VM
                    // exposes guest function constructability.
                    return Err(Fault::Unsupported);
                }
            }
            let prototype = heap.intrinsic(Intrinsic::ArrayPrototype)?;
            return Ok(Step::Complete(
                pin!(array_from_values(host, budget, heap, call.args, prototype)).await?,
            ));
        }
        ArrayMethod::Slice => {
            return invoke!(Slice, array_slice::begin(host, budget, heap, call));
        }
        ArrayMethod::Concat => {
            return invoke!(Concat, array_concat::begin(host, budget, heap, call));
        }
        ArrayMethod::Splice | ArrayMethod::ToSpliced => {
            return invoke!(
                Splice,
                array_splice::begin(host, budget, heap, method, call)
            );
        }
        ArrayMethod::CopyWithin | ArrayMethod::Fill | ArrayMethod::Reverse => {
            return invoke!(Edit, array_edit::begin(host, budget, heap, method, call));
        }
        ArrayMethod::Push => {
            return pin!(deque(host, budget, heap, array_deque::Method::Push, call)).await;
        }
        ArrayMethod::Pop => {
            return pin!(deque(host, budget, heap, array_deque::Method::Pop, call)).await;
        }
        ArrayMethod::Shift => {
            return pin!(deque(host, budget, heap, array_deque::Method::Shift, call)).await;
        }
        ArrayMethod::Unshift => {
            return pin!(deque(
                host,
                budget,
                heap,
                array_deque::Method::Unshift,
                call
            ))
            .await;
        }
        ArrayMethod::At => Method::At,
        ArrayMethod::Includes => Method::Includes,
        ArrayMethod::IndexOf => Method::IndexOf,
        ArrayMethod::LastIndexOf => Method::LastIndexOf,
        // The enclosing native dispatcher handles other Array families.
        ArrayMethod::From
        | ArrayMethod::FromAsync
        | ArrayMethod::Entries
        | ArrayMethod::Every
        | ArrayMethod::Filter
        | ArrayMethod::Find
        | ArrayMethod::FindIndex
        | ArrayMethod::FindLast
        | ArrayMethod::FindLastIndex
        | ArrayMethod::Flat
        | ArrayMethod::FlatMap
        | ArrayMethod::ForEach
        | ArrayMethod::Join
        | ArrayMethod::Keys
        | ArrayMethod::Map
        | ArrayMethod::Reduce
        | ArrayMethod::ReduceRight
        | ArrayMethod::Some
        | ArrayMethod::Sort
        | ArrayMethod::ToLocaleString
        | ArrayMethod::ToReversed
        | ArrayMethod::ToSorted
        | ArrayMethod::ToString
        | ArrayMethod::Values
        | ArrayMethod::With
        | ArrayMethod::Next => return Err(Fault::Unsupported),
    };
    invoke!(
        Search,
        array_search::begin(host, budget, heap, method, call)
    )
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
        Err(reason) => {
            heap.check_value(reason)?;
            return Ok(Step::Complete(BuiltinStep::Throw(reason)));
        }
    };
    heap.check_value(value)?;
    match resume.0 {
        Phase::Concat(next) => invoke!(
            Concat,
            array_concat::resume(host, budget, heap, next, call, value)
        ),
        Phase::Splice(next) => invoke!(
            Splice,
            array_splice::resume(host, budget, heap, next, call, value)
        ),
        Phase::Slice(next) => invoke!(
            Slice,
            array_slice::resume(host, budget, heap, next, call, value)
        ),
        Phase::Edit(next) => invoke!(
            Edit,
            array_edit::resume(host, budget, heap, next, call, value)
        ),
        Phase::Deque(next) => invoke!(
            Deque,
            array_deque::resume(host, budget, heap, next, call, Ok(value))
        ),
        Phase::Prototype(target) => {
            let Some(prototype) = constructor_prototype::finish(
                host,
                budget,
                heap,
                target,
                value,
                Intrinsic::ArrayPrototype,
            )?
            else {
                return Ok(TYPE_ERROR);
            };
            pin!(construct(host, budget, heap, call, prototype)).await
        }
        Phase::Search(next) => invoke!(
            Search,
            array_search::resume(host, budget, heap, next, call, value)
        ),
    }
}

async fn deque<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: array_deque::Method,
    call: Call<'_>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    Ok(pin!(array_deque::begin(host, budget, heap, method, call))
        .await?
        .map_resume(|next| Resume(Phase::Deque(next))))
}

async fn construct<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
    prototype: ObjectId,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    if let [Value::Number(n)] = call.args {
        let Some(length) = array_length(*n) else {
            return Ok(RANGE_ERROR);
        };
        let length = usize::try_from(length).map_err(|_| Fault::Overflow)?;
        return Ok(Step::Complete(
            pin!(array_create(host, budget, heap, length, Some(prototype))).await?,
        ));
    }
    Ok(Step::Complete(
        pin!(array_from_values(host, budget, heap, call.args, prototype)).await?,
    ))
}

const fn returned(value: Value) -> Step {
    Step::Complete(BuiltinStep::Return(value))
}
