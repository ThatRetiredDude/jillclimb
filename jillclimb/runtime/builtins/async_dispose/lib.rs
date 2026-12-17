//! `AsyncDisposableStack` cleanup. The VM owns `PromiseResolve` and parks
//! these continuations on the same await path as an async function.
#![no_std]

use core::pin::pin;

use jillclimb_async_step::AsyncStep;
use jillclimb_call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_disposal::{Action, Mode, ResourceId, Stack};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_jobs::Callbacks;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_value::{ObjectId, Value};

type Step = AsyncStep<Resume>;

#[derive(Clone, Copy, Debug)]
pub struct Resume {
    root: ObjectId,
    callbacks: Callbacks,
    initial: Option<ObjectId>,
    error: Option<Value>,
    stage: Stage,
}

impl Resume {
    pub const fn callbacks(&self) -> Callbacks {
        self.callbacks
    }

    pub const fn take_output(&mut self) -> Value {
        match self.initial.take() {
            Some(id) => Value::Object(id),
            None => Value::Undefined,
        }
    }

    fn advance<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        mut next: Option<ResourceId>,
        mut wait: Wait,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        while let Some(current) = next {
            budget.charge(host, Resource::Fuel, 1)?;
            let (action, previous) = heap.resource(self.root, current)?;
            next = previous;
            let fallback = matches!(action, Action::Use { fallback: true, .. });
            // TODO(anp) Persist the registering realm before enabling
            // synchronous wrappers in instances with multiple globals.
            if fallback && heap.has_secondary() {
                return Err(Fault::Unsupported);
            }
            self.stage = Stage::Method {
                previous,
                wait,
                fallback,
            };
            if let Some(call) = jillclimb_disposable_builtin::invoke(heap, action, self)? {
                return Ok(Step::Run(call));
            }
            if matches!(wait, Wait::None) {
                wait = Wait::Needed;
            }
        }
        if let Wait::Needed = wait {
            return Ok(self.awaiting(None, Value::Undefined));
        }
        let (callee, value) = if let Some(error) = self.error {
            (self.callbacks.reject, error)
        } else {
            (self.callbacks.resolve, Value::Undefined)
        };
        self.stage = Stage::Settled;
        Ok(Step::Run(CallStep::Call {
            callee,
            receiver: Value::Undefined,
            args: Arguments::One(value),
            resume: self,
        }))
    }

    const fn awaiting(mut self, next: Option<ResourceId>, value: Value) -> Step {
        self.stage = Stage::Waiting(next);
        Step::Await(value, self)
    }

    /// Direct throws continue synchronously. A sync fallback translates
    /// a throw to a rejected promise and ignores any normal return value.
    async fn resume<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        result: Result<Value, Value>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let (Ok(value) | Err(value)) = result;
        heap.check_value(value)?;
        let (next, wait) = match self.stage {
            Stage::Method {
                previous,
                wait,
                fallback,
            } => {
                if fallback {
                    let id = pin!(jillclimb_promise_objects::completed(
                        host,
                        budget,
                        heap,
                        result.map(|_| ())
                    ))
                    .await?;
                    return Ok(self.awaiting(previous, Value::Object(id)));
                }
                if let Ok(value) = result {
                    return Ok(self.awaiting(previous, value));
                }
                (previous, wait)
            }
            Stage::Waiting(previous) => (previous, Wait::Performed),
            Stage::Settled => {
                result.map_err(|_| Fault::InvalidState)?;
                return Ok(deliver(self.take_output()));
            }
        };
        if let Err(reason) = result {
            self.error = Some(
                pin!(jillclimb_disposable_builtin::combine(
                    host, budget, heap, self.error, reason
                ))
                .await?,
            );
        }
        self.advance(host, budget, heap, next, wait)
    }
}

#[derive(Clone, Copy, Debug)]
enum Stage {
    Method {
        previous: Option<ResourceId>,
        wait: Wait,
        fallback: bool,
    },
    Waiting(Option<ResourceId>),
    Settled,
}

/// Every record has async-dispose kind. Empty entries require one
/// final await only when no method result has been awaited.
#[derive(Clone, Copy, Debug)]
enum Wait {
    None,
    Needed,
    Performed,
}

pub async fn invoke<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
    next: Option<(Resume, Result<Value, Value>)>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    if let Some((next, result)) = next {
        return pin!(next.resume(host, budget, heap, result)).await;
    }
    if call.new_target.is_some() {
        return Ok(Step::Run(CallStep::Complete(BuiltinStep::Error(
            ErrorKind::Type,
        ))));
    }
    if let Value::Object(receiver) = call.receiver
        && let Some((root, list)) = heap.disposable_stack(receiver)?
        && list.mode() == Mode::Async
    {
        if list.owner(root) != Some(receiver) {
            let id = pin!(jillclimb_promise_objects::completed(
                host,
                budget,
                heap,
                Ok(())
            ))
            .await?;
            return Ok(deliver(Value::Object(id)));
        }
        pin!(heap.reserve(host, budget, 10, 10)).await?;
        let mut batch = heap.batch();
        let capability = jillclimb_promise_objects::new_capability(host, budget, &mut batch)?;
        let kind = ObjectKind::DisposableStack(Stack::Original(list.disposed()));
        batch.commit_kind(host, budget, root, kind)?;
        return Resume {
            root,
            callbacks: capability.callbacks,
            initial: Some(capability.promise),
            error: None,
            stage: Stage::Settled,
        }
        .advance(host, budget, heap, list.head(), Wait::None);
    }
    // A brand error rejects a fresh promise. Publish both objects in
    // one batch even when host storage fails or cancellation arrives.
    pin!(heap.reserve(host, budget, 2, 0)).await?;
    let mut batch = heap.batch();
    let reason = pin!(jillclimb_bootstrap::guest_error(
        host,
        budget,
        &mut batch,
        ErrorKind::Type
    ))
    .await?;
    let id = pin!(jillclimb_promise_objects::completed(
        host,
        budget,
        &mut batch,
        Err(reason)
    ))
    .await?;
    budget.check(host)?;
    batch.commit();
    Ok(deliver(Value::Object(id)))
}

const fn deliver(value: Value) -> Step {
    Step::Run(CallStep::Complete(BuiltinStep::Return(value)))
}
