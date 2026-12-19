//! Array construction, inspection and indexed search.
#![no_std]

use core::pin::pin;

use jillclimb_array_deque::Method as Deque;
use jillclimb_array_edit::Method as Edit;
use jillclimb_array_search::Method as Search;
use jillclimb_array_species::{array_create, array_from_values};
use jillclimb_array_splice::Method as Splice;
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, ObjectKind, PendingGetter};
use jillclimb_intrinsic::{ArrayMethod, Builtin, Intrinsic};
use jillclimb_length::array_length;
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::{ObjectId, Value};

// Poll into one result slot to bound the size of the native frame.
macro_rules! invoke {
    ($out:ident, $handler:expr, $family:path, $reply:path) => {
        pin!(jillclimb_call::wrap(
            pin!($handler),
            |r| $reply($family(r)),
            &mut $out
        ))
        .await
    };
}

const TYPE_ERROR: Step = Step::Complete(BuiltinStep::Error(ErrorKind::Type));
const RANGE_ERROR: Step = Step::Complete(BuiltinStep::Error(ErrorKind::Range));

type Step = CallStep<Resume>;

/// State across an observable property read or numeric conversion.
#[derive(Clone, Copy, Debug)]
pub struct Resume(Next);

#[derive(Clone, Copy, Debug)]
enum Next {
    Prototype(Constructor),
    Local(PendingGetter<Phase>),
    Concat(jillclimb_array_concat::Resume),
    Deque(jillclimb_array_deque::Resume),
    Splice(jillclimb_array_splice::Resume),
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Edit(jillclimb_array_edit::Resume),
    Slice(jillclimb_array_slice::Resume),
    Search(jillclimb_array_search::Resume),
}

// Each family needs only one poll site, regardless of how many methods
// use it. This keeps result temporaries out of the native dispatch frame.
enum Static {
    Constructor,
    IsArray,
    Species,
    Of,
}

enum Selection {
    Deque(Deque),
    Slice,
    Concat,
    Splice(Splice),
    Edit(Edit),
    Search(Search),
    Static(Static),
}

#[derive(Clone, Copy)]
enum Reply {
    Bound(Next),
    Local(Phase),
}

/// A constructor lookup retains the original argument loan. Keep its
/// prototype and reply temporaries off the stack of an indexed operation.
#[derive(Clone, Copy, Debug)]
struct Constructor {
    frame: jillclimb_array_like::Arguments,
    lookup: jillclimb_constructor_prototype::Lookup,
}
impl Constructor {
    async fn resume<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        args: &[Value],
        result: Result<Value, Value>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let (items, value) = match pin!(self.frame.reply(host, budget, heap, args, result)).await? {
            Ok(reply) => reply,
            Err(reason) => return Ok(Step::Complete(BuiltinStep::Throw(reason))),
        };
        let Some(prototype) = self.lookup.finish(host, budget, heap, value)? else {
            return Ok(TYPE_ERROR);
        };
        pin!(construct(host, budget, heap, items, prototype)).await
    }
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
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
    if call.new_target.is_some() && method != ArrayMethod::Constructor {
        return Ok(TYPE_ERROR);
    }
    let Some(method) = select(method, call) else {
        return Err(Fault::Unsupported);
    };
    // A single slot receives all replies. Local phases acquire their
    // heap owner only after the handler has released its borrow.
    let mut output = Err(Fault::InvalidState);
    match method {
        Selection::Deque(method) => invoke!(
            output,
            jillclimb_array_deque::begin(host, budget, heap, method, call),
            Next::Deque,
            Reply::Bound
        ),
        Selection::Concat => invoke!(
            output,
            jillclimb_array_concat::begin(host, budget, heap, call),
            Next::Concat,
            Reply::Bound
        ),
        Selection::Splice(method) => invoke!(
            output,
            jillclimb_array_splice::begin(host, budget, heap, method, call),
            Next::Splice,
            Reply::Bound
        ),
        Selection::Slice => invoke!(
            output,
            jillclimb_array_slice::begin(host, budget, heap, call),
            Phase::Slice,
            Reply::Local
        ),
        Selection::Edit(method) => invoke!(
            output,
            jillclimb_array_edit::begin(host, budget, heap, method, call.receiver),
            Phase::Edit,
            Reply::Local
        ),
        Selection::Search(method) => invoke!(
            output,
            jillclimb_array_search::begin(host, budget, heap, method, call.receiver),
            Phase::Search,
            Reply::Local
        ),
        Selection::Static(method) => {
            return pin!(static_method(host, budget, heap, method, call)).await;
        }
    }
    issue(heap, &mut output)
}

/// Move the completed slot here so its widest temporaries stay off
/// the caller's native stack while polling a nested property write.
fn issue<H>(
    heap: &mut Heap<H>,
    result: &mut Result<CallStep<Reply>, Fault<H::Error>>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    core::mem::replace(result, Err(Fault::InvalidState))?.try_map_resume(|next| match next {
        Reply::Bound(bound) => Ok(Resume(bound)),
        Reply::Local(phase) => heap
            .suspend_getter(phase)
            .map(|owner| Resume(Next::Local(owner))),
    })
}

fn select(method: ArrayMethod, call: Call<'_>) -> Option<Selection> {
    let method = match method {
        ArrayMethod::Constructor => Selection::Static(Static::Constructor),
        ArrayMethod::IsArray => Selection::Static(Static::IsArray),
        ArrayMethod::Species => Selection::Static(Static::Species),
        ArrayMethod::Of => Selection::Static(Static::Of),
        ArrayMethod::Slice => Selection::Slice,
        ArrayMethod::Concat => Selection::Concat,
        ArrayMethod::Splice => Selection::Splice(Splice::Splice),
        ArrayMethod::ToSpliced => Selection::Splice(Splice::ToSpliced),
        ArrayMethod::CopyWithin => Selection::Edit(Edit::CopyWithin {
            target: call.arg(0),
            start: call.arg(1),
            end: call.arg(2),
        }),
        ArrayMethod::Fill => Selection::Edit(Edit::Fill {
            value: call.arg(0),
            start: call.arg(1),
            end: call.arg(2),
        }),
        ArrayMethod::Reverse => Selection::Edit(Edit::Reverse),
        ArrayMethod::Push => Selection::Deque(Deque::Push),
        ArrayMethod::Pop => Selection::Deque(Deque::Pop),
        ArrayMethod::Shift => Selection::Deque(Deque::Shift),
        ArrayMethod::Unshift => Selection::Deque(Deque::Unshift),
        ArrayMethod::At => Selection::Search(Search::At(call.arg(0))),
        ArrayMethod::Includes => Selection::Search(Search::Includes {
            needle: call.arg(0),
            from: call.arg(1),
        }),
        ArrayMethod::IndexOf => Selection::Search(Search::IndexOf {
            needle: call.arg(0),
            from: call.arg(1),
        }),
        ArrayMethod::LastIndexOf => Selection::Search(Search::LastIndexOf {
            needle: call.arg(0),
            from: call.args.get(1).copied(),
        }),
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
        | ArrayMethod::Next => return None,
    };
    Some(method)
}

/// Keep constructor lookup off the native stack used by indexed operations.
async fn static_method<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: Static,
    call: Call<'_>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    match method {
        Static::Constructor => {
            let target = if let Some(target) = call.new_target {
                target
            } else {
                heap.intrinsic(Intrinsic::Array)?
            };
            let step = pin!(jillclimb_constructor_prototype::begin(
                host,
                budget,
                heap,
                target,
                Intrinsic::ArrayPrototype
            ))
            .await?;
            let prototype = match step {
                jillclimb_constructor_prototype::Step::Ready(id) => id,
                jillclimb_constructor_prototype::Step::Invoke(step) => {
                    return step.try_map_resume(|lookup| {
                        let frame = jillclimb_array_like::Arguments::capture(heap, call.args)?;
                        Ok(Resume(Next::Prototype(Constructor { frame, lookup })))
                    });
                }
            };
            pin!(construct(host, budget, heap, call.args, prototype)).await
        }
        Static::IsArray => {
            let Some(array) = jillclimb_array_like::is_array(host, budget, heap, call.arg(0))?
            else {
                return Ok(TYPE_ERROR);
            };
            Ok(returned(Value::Boolean(array)))
        }
        Static::Species => Ok(returned(call.receiver)),
        Static::Of => {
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
            Ok(Step::Complete(
                pin!(array_from_values(host, budget, heap, call.args, prototype)).await?,
            ))
        }
    }
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    resume: Resume,
    args: &[Value],
    result: Result<Value, Value>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let mut output = Err(Fault::InvalidState);
    match resume.0 {
        Next::Prototype(next) => return pin!(next.resume(host, budget, heap, args, result)).await,
        Next::Concat(next) => invoke!(
            output,
            jillclimb_array_concat::resume(host, budget, heap, next, args, result),
            Next::Concat,
            Reply::Bound
        ),
        Next::Splice(next) => invoke!(
            output,
            jillclimb_array_splice::resume(host, budget, heap, next, args, result),
            Next::Splice,
            Reply::Bound
        ),
        Next::Deque(next) => invoke!(
            output,
            jillclimb_array_deque::resume(host, budget, heap, next, args, result),
            Next::Deque,
            Reply::Bound
        ),
        Next::Local(saved) => return pin!(observe(host, budget, heap, saved, result)).await,
    }
    issue(heap, &mut output)
}

async fn observe<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    saved: PendingGetter<Phase>,
    result: Result<Value, Value>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let phase = saved.enter(heap)?;
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
    let (Ok(value) | Err(value)) = result;
    heap.check_value(value)?;
    if result.is_err() {
        return Ok(Step::Complete(BuiltinStep::Throw(value)));
    }
    let mut output = Err(Fault::InvalidState);
    match phase {
        Phase::Slice(next) => invoke!(
            output,
            jillclimb_array_slice::resume(host, budget, heap, next, value),
            Phase::Slice,
            Reply::Local
        ),
        Phase::Edit(next) => invoke!(
            output,
            jillclimb_array_edit::resume(host, budget, heap, next, value),
            Phase::Edit,
            Reply::Local
        ),
        Phase::Search(next) => invoke!(
            output,
            jillclimb_array_search::resume(host, budget, heap, next, value),
            Phase::Search,
            Reply::Local
        ),
    }
    issue(heap, &mut output)
}

async fn construct<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    args: &[Value],
    prototype: ObjectId,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    if let [Value::Number(n)] = args {
        let Some(length) = array_length(*n) else {
            return Ok(RANGE_ERROR);
        };
        let length = usize::try_from(length).map_err(|_| Fault::Overflow)?;
        return Ok(Step::Complete(
            pin!(array_create(host, budget, heap, length, Some(prototype))).await?,
        ));
    }
    Ok(Step::Complete(
        pin!(array_from_values(host, budget, heap, args, prototype)).await?,
    ))
}

const fn returned(value: Value) -> Step {
    Step::Complete(BuiltinStep::Return(value))
}
