//! Iterator constructor, prototype accessors and synchronous consumers.
#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_constructor_prototype::Step as Prototype;
use jillclimb_error_object::Diagnostic;
use jillclimb_heap::{Heap, HeapHost, ObjectKind, PendingGetter};
use jillclimb_intrinsic::{Intrinsic, IteratorMethod};
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::{ObjectId, Value};

const TYPE_ERROR: Step = Step::Complete(BuiltinStep::Error(ErrorKind::Type));
type Step = CallStep<Resume>;

#[derive(Clone, Copy, Debug)]
pub struct Resume {
    owner: PendingGetter<()>,
    next: Next,
}

impl Resume {
    pub fn preserves_throw<H>(&self, heap: &Heap<H>) -> bool
    where
        H: HeapHost,
    {
        matches!(&self.next, Next::Visit(next) if next.preserves_throw())
            || matches!(&self.next, Next::Lazy(next) if next.preserves_throw(heap))
    }

    /// The outer dispatcher must join the issuing heap before charging its step.
    pub const fn owner(&self) -> PendingGetter<()> {
        self.owner
    }

    /// Only a suspension may retain heap-local iterators, predicates or
    /// new targets. A complete step needs no heap identity.
    fn bind<H, R>(
        heap: &mut Heap<H>,
        step: CallStep<R>,
        next: impl FnOnce(R) -> Next,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
        R: Copy,
    {
        if let CallStep::Complete(done) = step {
            return Ok(Step::Complete(done));
        }
        let owner = heap.suspend_getter(())?;
        Ok(step.map_resume(|r| Self {
            owner,
            next: next(r),
        }))
    }
}

#[derive(Clone, Copy, Debug)]
enum Next {
    Prototype(jillclimb_constructor_prototype::Lookup),
    Write(jillclimb_prototype_setter::Resume),
    Wrap(jillclimb_iterator_wrap::Resume),
    Visit(jillclimb_iterator_visit::Resume),
    Lazy(jillclimb_iterator_lazy::Resume),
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
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
    if method == IteratorMethod::Constructor {
        return pin!(constructor(host, budget, heap, call.new_target)).await;
    }
    if call.new_target.is_some() {
        return Ok(TYPE_ERROR);
    }
    if matches!(
        method,
        IteratorMethod::Every
            | IteratorMethod::Some
            | IteratorMethod::Find
            | IteratorMethod::ForEach
            | IteratorMethod::Reduce
            | IteratorMethod::Includes
    ) {
        let step = pin!(jillclimb_iterator_visit::begin(
            host, budget, heap, method, call
        ))
        .await?;
        return Resume::bind(heap, step, Next::Visit);
    }
    if matches!(
        method,
        IteratorMethod::Dispose
            | IteratorMethod::From
            | IteratorMethod::WrapNext
            | IteratorMethod::WrapReturn
    ) {
        let step = pin!(jillclimb_iterator_wrap::begin(
            host, budget, heap, method, call
        ))
        .await?;
        return Resume::bind(heap, step, Next::Wrap);
    }
    if matches!(
        method,
        IteratorMethod::Map
            | IteratorMethod::Filter
            | IteratorMethod::FlatMap
            | IteratorMethod::Take
            | IteratorMethod::Drop
            | IteratorMethod::HelperNext
            | IteratorMethod::HelperReturn
    ) {
        let step = pin!(jillclimb_iterator_lazy::begin(
            host, budget, heap, method, call
        ))
        .await?;
        return Resume::bind(heap, step, Next::Lazy);
    }
    if let Some(setter) = jillclimb_prototype_setter::Setter::iterator(method, call.arg(0)) {
        let step = pin!(jillclimb_prototype_setter::begin(
            host,
            budget,
            heap,
            setter,
            call.receiver
        ))
        .await?;
        return Resume::bind(heap, step, Next::Write);
    }
    let value = if method == IteratorMethod::GetConstructor {
        Value::Object(heap.intrinsic(Intrinsic::Iterator)?)
    } else if method == IteratorMethod::GetToStringTag {
        Value::String(
            pin!(jillclimb_coerce::ascii_string(
                host,
                budget,
                heap,
                b"Iterator"
            ))
            .await?,
        )
    } else {
        // Helpers that require frame registers are routed through builtin_work.
        return Err(Fault::Unsupported);
    };
    Ok(Step::Complete(BuiltinStep::Return(value)))
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    next: Resume,
    result: Result<Value, Value>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    // Reject even a thrown reply before charging or suspending dispatch.
    let owner = next.owner;
    owner.enter(heap)?;
    if let Next::Prototype(lookup) = next.next {
        lookup.check_heap(heap)?;
    }
    budget.check(host)?;
    // Forwarding a wrapped result need not dereference its slot again.
    let (Ok(value) | Err(value)) = result;
    heap.check_value(value)?;
    budget.charge_fuel(host, 1).await?;
    let mut step = Err(Fault::InvalidState);
    match next.next {
        Next::Lazy(next) => {
            pin!(jillclimb_call::wrap(
                pin!(next.resume(host, budget, heap, result)),
                |r| Resume {
                    owner,
                    next: Next::Lazy(r)
                },
                &mut step
            ))
            .await;
            step
        }
        Next::Visit(next) => {
            pin!(jillclimb_call::wrap(
                pin!(next.resume(host, budget, heap, result)),
                |r| Resume {
                    owner,
                    next: Next::Visit(r)
                },
                &mut step
            ))
            .await;
            step
        }
        Next::Write(next) => {
            pin!(jillclimb_call::wrap(
                pin!(next.resume(host, budget, heap, result)),
                |r| Resume {
                    owner,
                    next: Next::Write(r)
                },
                &mut step
            ))
            .await;
            step
        }
        Next::Wrap(next) => {
            pin!(jillclimb_call::wrap(
                pin!(next.resume(host, budget, heap, result)),
                |r| Resume {
                    owner,
                    next: Next::Wrap(r)
                },
                &mut step
            ))
            .await;
            step
        }
        Next::Prototype(lookup) => match result {
            Ok(value) => {
                let Some(prototype) = lookup.finish(host, budget, heap, value)? else {
                    return Ok(TYPE_ERROR);
                };
                pin!(create_instance(host, budget, heap, prototype)).await
            }
            Err(reason) => Ok(Step::Complete(BuiltinStep::Throw(reason))),
        },
    }
}

/// Only a different new target reaches `GetPrototypeFromConstructor`.
async fn constructor<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    target: Option<ObjectId>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let issue = match target {
        None => Diagnostic::Type("cannot call Iterator without 'new'"),
        Some(target) if target == heap.intrinsic(Intrinsic::Iterator)? => {
            Diagnostic::Type("subclass Iterator instead of constructing it directly")
        }
        Some(target) => {
            let step = pin!(jillclimb_constructor_prototype::begin(
                host,
                budget,
                heap,
                target,
                Intrinsic::IteratorPrototype
            ))
            .await?;
            return match step {
                Prototype::Ready(prototype) => {
                    pin!(create_instance(host, budget, heap, prototype)).await
                }
                Prototype::Invoke(step) => Resume::bind(heap, step, Next::Prototype),
            };
        }
    };
    let object = pin!(issue.create(host, budget, heap)).await?;
    Ok(Step::Complete(BuiltinStep::Throw(Value::Object(object))))
}

async fn create_instance<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    prototype: ObjectId,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    pin!(heap.reserve(host, budget, 1, 0)).await?;
    let id = heap.create_object(host, budget, ObjectKind::Ordinary, Some(prototype))?;
    Ok(Step::Complete(BuiltinStep::Return(Value::Object(id))))
}
