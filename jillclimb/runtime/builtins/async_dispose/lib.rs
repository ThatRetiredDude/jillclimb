//! `AsyncDisposableStack` cleanup. The VM owns `PromiseResolve` and parks
//! these continuations on the same await path as an async function.
#![no_std]

use core::pin::pin;

use jillclimb_async_step::AsyncStep;
use jillclimb_call::{BuiltinStep, CallStep, ErrorKind, Request};
use jillclimb_disposal::{Action, Method};
use jillclimb_heap::{Heap, HeapHost, ResourceCursor, Resources};
use jillclimb_jobs::AwaitOutput;
use jillclimb_policy::{Budget, Fault};
use jillclimb_promise_objects::AsyncOutput;
use jillclimb_value::Value;

pub type Step = AsyncStep<Resume>;

#[derive(Clone, Copy, Debug)]
pub struct Resume {
    // Cleanup can still await, suppress an error or settle the Promise
    // after the last resource cursor has released its heap identity.
    output: AsyncOutput,
    error: Option<Value>,
    stage: Stage,
}

impl Resume {
    pub const fn callbacks(&self) -> AwaitOutput {
        self.output.callbacks()
    }

    pub fn take_output<H>(&mut self, heap: &Heap<H>) -> Result<Value, Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.output.take_output(heap)
    }

    fn advance<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        mut next: Option<ResourceCursor<Action>>,
        mut wait: Wait,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        while let Some(current) = next {
            let (action, previous) = current.enter(host, budget, heap)?;
            next = previous;
            let method = match action {
                Action::Empty => {
                    if matches!(wait, Wait::None) {
                        wait = Wait::Needed;
                    }
                    continue;
                }
                Action::Call(method) => {
                    self.stage = Stage::Method { previous, wait };
                    method
                }
                Action::Fallback { method, receiver } => {
                    // TODO(anp) Persist the registering realm before enabling
                    // synchronous wrappers in instances with multiple globals.
                    if heap.has_secondary() {
                        return Err(Fault::Unsupported);
                    }
                    self.stage = Stage::Fallback(previous);
                    Method::Use { method, receiver }
                }
            };
            let call = jillclimb_disposable_builtin::invoke(method, self);
            return Ok(Step::Run(call));
        }
        if let Wait::Needed = wait {
            return Ok(self.awaiting(None, Value::Undefined));
        }
        Ok(Step::Settle(
            self.output,
            self.error.map_or(Ok(Value::Undefined), Err),
        ))
    }

    const fn awaiting(mut self, next: Option<ResourceCursor<Action>>, value: Value) -> Step {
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
        heap.await_callbacks(self.output.callbacks())?;
        heap.check_value(value)?;
        budget.check(host)?;
        let (next, wait) = match self.stage {
            Stage::Fallback(previous) => {
                let id = pin!(jillclimb_promise_objects::completed(
                    host,
                    budget,
                    heap,
                    result.map(|_| ())
                ))
                .await?;
                return Ok(self.awaiting(previous, Value::Object(id)));
            }
            Stage::Method { previous, wait } => {
                if let Ok(value) = result {
                    return Ok(self.awaiting(previous, value));
                }
                (previous, wait)
            }
            Stage::Waiting(previous) => (previous, Wait::Performed),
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
        previous: Option<ResourceCursor<Action>>,
        wait: Wait,
    },
    Fallback(Option<ResourceCursor<Action>>),
    Waiting(Option<ResourceCursor<Action>>),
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
    request: Request<'_, Resume>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    budget.check(host)?;
    let call = match request {
        Request::Begin(call) => call,
        Request::Resume(next, result) => {
            return pin!(next.resume(host, budget, heap, result)).await;
        }
    };
    if call.new_target.is_some() {
        return Ok(Step::Run(CallStep::Complete(BuiltinStep::Error(
            ErrorKind::Type,
        ))));
    }
    if let Value::Object(receiver) = call.receiver
        && let Some(stack) = heap.disposable_stack(receiver)?
        && let Resources::Async(_) = stack.resources()
    {
        if stack.owner() != Some(receiver) {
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
        let cursor = batch.commit_async_disposal(host, budget, receiver)?;
        return Resume {
            output: AsyncOutput::initial(heap, capability)?,
            error: None,
            stage: Stage::Waiting(None),
        }
        .advance(host, budget, heap, cursor, Wait::None);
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
