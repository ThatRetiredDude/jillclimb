//! Atomic wait results, explicit timers, and agent-local promise resolution.
#![no_std]

use core::convert::Infallible;
use core::future::poll_fn;
use core::num::NonZeroU32;
use core::pin::pin;
use core::task::Poll;

use jillclimb_atomics::Address;
use jillclimb_buffers::{BufferHost, BufferId, Buffers};
use jillclimb_call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use jillclimb_clock::ClockHost;
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_jobs::{Deadline, Function, Promise, Waiter};
use jillclimb_policy::{Budget, Capability, Fault, Host, Resource};
use jillclimb_property::Descriptor;
use jillclimb_shared_wait::{Admission, Agent, Delivery, Place, Reason, Sleep, WaitSignal};
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

const NOT_EQUAL: &str = "not-equal";

/// All guest handles belong exclusively to this running instance.
pub struct Context<'a, H: HeapHost + BufferHost> {
    pub host: &'a H,
    pub budget: &'a mut Budget,
    pub heap: &'a mut Heap<H>,
    pub buffers: &'a Buffers<H>,
    pub agent: Option<&'a Agent<'a>>,
}

impl<'a, H: HeapHost + BufferHost> Context<'a, H> {
    fn service(&self, address: Address) -> Result<Service<'a>, Fault<H::Error>> {
        let ObjectKind::ArrayBuffer(id) = self.heap.kind(address.buffer)? else {
            return Err(Fault::InvalidState);
        };
        let block = match self.buffers.shared::<Infallible>(self.host, id) {
            Ok(Some(block)) => block,
            Ok(None) => return Ok(Service::Isolated),
            Err(fault) => return Err(fault.widen()),
        };
        let Some(queue) = block.memory().waiters() else {
            return Ok(Service::Disabled);
        };
        let Some(agent) = self.agent.filter(|agent| agent.belongs_to(queue)) else {
            return Err(Fault::MissingCapability(Capability::AtomicWait));
        };
        Ok(Service::Shared(Target {
            agent,
            id,
            offset: address.byte_offset,
        }))
    }

    fn wait_target(&self, address: Address) -> Result<Option<Target<'a>>, Fault<H::Error>> {
        match self.service(address)? {
            Service::Disabled => Err(Fault::MissingCapability(Capability::AtomicWait)),
            Service::Isolated => Ok(None),
            Service::Shared(target) => Ok(Some(target)),
        }
    }

    /// Consume a notification or attempt a timeout. A timeout that
    /// loses must leave resolution to the receiving agent's queued job.
    pub async fn wake(
        &mut self,
        id: ObjectId,
        reason: Reason,
    ) -> Result<Option<ObjectId>, Fault<H::Error>> {
        let ObjectKind::Promise(promise) = self.heap.kind(id)? else {
            return Err(Fault::InvalidState);
        };
        let Some(waiter) = promise.waiter() else {
            return Err(Fault::InvalidState);
        };
        let address = Address {
            buffer: waiter.buffer,
            byte_offset: waiter.byte_offset,
        };
        if let Some(target) = self.wait_target(address)? {
            let fresh = || target.place(self.host, self.buffers, 4);
            let Some(token) = NonZeroU32::new(id.index()) else {
                return Err(Fault::InvalidState);
            };
            match pin!(
                target
                    .agent
                    .remove(self.host, self.budget, fresh, token, reason)
            )
            .await
            {
                Ok(false) => return Ok(None),
                Err(fault) => return Err(fault.widen()),
                Ok(true) => {}
            }
            // Timed promises also cover remote delivery with their
            // single job reservation. Promise::wake releases it.
            if waiter.deadline.is_none()
                && let Err(fault) = self.budget.release::<Infallible>(Resource::Jobs, 1)
            {
                return Err(fault.widen());
            }
        }
        wake(self.host, self.budget, self.heap, id).map(Some)
    }
}

enum Service<'a> {
    Isolated,
    Disabled,
    Shared(Target<'a>),
}

struct Target<'a> {
    agent: &'a Agent<'a>,
    id: BufferId,
    offset: usize,
}

impl Target<'_> {
    fn place<'h, H>(
        &self,
        host: &'h H,
        buffers: &Buffers<H>,
        width: usize,
    ) -> Result<Place<'h>, Fault<Infallible>>
    where
        H: BufferHost,
    {
        let end = self.offset.checked_add(width).ok_or(Fault::Overflow)?;
        buffers
            .shared(host, self.id)?
            .ok_or(Fault::MissingCapability(Capability::SharedMemory))?
            .waitable(self.offset..end)
    }
}

pub enum Outcome {
    NotEqual,
    Equal(Comparison),
}

impl Outcome {
    pub const fn equal(address: Address, width: usize, expected: u64, delay: f64) -> Self {
        Self::Equal(Comparison {
            address,
            width,
            expected,
            delay,
        })
    }

    /// Stage all guest allocations before making a registration visible.
    /// Recheck the expected value under the monitor after suspension.
    pub async fn publish<H>(self, cx: &mut Context<'_, H>) -> Result<BuiltinStep, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + ClockHost<<H as Host>::Error>,
    {
        let message = match self {
            Self::NotEqual => NOT_EQUAL,
            Self::Equal(comparison) if comparison.delay <= 0.0 => message(Reason::Timeout),
            Self::Equal(comparison) => return pin!(comparison.schedule(cx)).await,
        };
        pin!(cx.heap.reserve(cx.host, cx.budget, 6, 19)).await?;
        immediate(cx, message).map(BuiltinStep::Return)
    }

    /// A matching synchronous zero timeout still registers and can race
    /// another agent's notify. Publish one primitive result on completion.
    pub async fn sleep<H>(self, cx: &mut Context<'_, H>) -> Result<BuiltinStep, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + ClockHost<<H as Host>::Error>,
    {
        pin!(cx.heap.reserve(cx.host, cx.budget, 1, 9)).await?;
        let message = match self {
            Self::NotEqual => NOT_EQUAL,
            Self::Equal(comparison) => match pin!(comparison.park(cx)).await? {
                Admission::Granted(reason) => message(reason),
                Admission::NotEqual => NOT_EQUAL,
                Admission::Full => return Ok(BuiltinStep::Error(ErrorKind::Range)),
            },
        };
        let id = cx.heap.intern_str(cx.host, cx.budget, message)?;
        Ok(BuiltinStep::Return(Value::String(id)))
    }
}

/// This comparison must be repeated atomically with shared registration.
/// Its initial result is valid only for immediately completed waits.
pub struct Comparison {
    address: Address,
    width: usize,
    expected: u64,
    delay: f64,
}

impl Comparison {
    async fn schedule<H>(self, cx: &mut Context<'_, H>) -> Result<BuiltinStep, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + ClockHost<<H as Host>::Error>,
    {
        let Self {
            address,
            width,
            expected,
            delay,
        } = self;
        let target = cx.wait_target(address)?;
        let host = cx.host;
        let jobs = usize::from(delay.is_finite() || target.is_some());
        let mut scheduled = cx.budget.reserve(host, Resource::Jobs, jobs)?;
        // One result, two names, two properties and a promise capability.
        pin!(cx.heap.reserve(host, &mut scheduled, 15, 20)).await?;
        let deadline = pin!(deadline(host, &mut scheduled, delay)).await?;
        let mut batch = cx.heap.batch();
        let pending = Pending::prepare(host, &mut scheduled, &mut batch, address, deadline)?;
        if let Err(stop) = scheduled.poll(host) {
            return Err(stop.fault());
        }
        if let Some(target) = target {
            let fresh = || target.place(host, cx.buffers, width);
            let Some(token) = NonZeroU32::new(pending.promise.index()) else {
                return Err(Fault::InvalidState);
            };
            let registered =
                pin!(
                    target
                        .agent
                        .register(host, &mut scheduled, fresh, expected, token)
                )
                .await;
            match registered {
                Ok(Admission::Granted(())) => {}
                Ok(Admission::Full) => return Ok(BuiltinStep::Error(ErrorKind::Range)),
                Ok(Admission::NotEqual) => {
                    drop(batch);
                    drop(scheduled);
                    return immediate(cx, NOT_EQUAL).map(BuiltinStep::Return);
                }
                Err(fault) => return Err(fault.widen()),
            }
        }
        batch.commit();
        scheduled.keep();
        Ok(BuiltinStep::Return(pending.result))
    }

    async fn park<H>(self, cx: &mut Context<'_, H>) -> Result<Admission<Reason>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + ClockHost<<H as Host>::Error>,
    {
        let Self {
            address,
            width,
            expected,
            delay,
        } = self;
        let host = cx.host;
        let target = cx.wait_target(address)?;
        let immediate = delay <= 0.0;
        let at = if immediate {
            None
        } else {
            pin!(deadline(host, cx.budget, delay))
                .await?
                .map(Deadline::as_millis)
        };
        let permit = || {
            if host.can_suspend() {
                Ok(())
            } else {
                Err(Fault::MissingCapability(Capability::AtomicWait))
            }
        };
        let sleep = if let Some(target) = &target {
            let fresh = || {
                permit()?;
                target.place(host, cx.buffers, width)
            };
            match pin!(target.agent.sleep(host, cx.budget, fresh, expected)).await {
                Ok(Admission::Granted(sleep)) => Some(sleep),
                Ok(Admission::NotEqual) => return Ok(Admission::NotEqual),
                Ok(Admission::Full) => return Ok(Admission::Full),
                Err(fault) => return Err(fault.widen()),
            }
        } else {
            None
        };
        let recheck = || {
            permit()?;
            if let Some(target) = &target {
                target.place(host, cx.buffers, width)?;
            }
            Ok(())
        };
        if !immediate {
            let signal = sleep.as_ref().map(Sleep::signal).unwrap_or_default();
            pin!(suspend(host, cx.budget, signal, at, &recheck)).await?;
        }
        let reason = if let Some(sleep) = sleep {
            match pin!(sleep.finish(host, cx.budget)).await {
                Ok(reason) => reason,
                Err(fault) => return Err(fault.widen()),
            }
        } else {
            Reason::Timeout
        };
        if let Err(fault) = recheck() {
            return Err(fault.widen());
        }
        Ok(Admission::Granted(reason))
    }
}

/// A pending Promise and its guest result, still local to a heap batch.
struct Pending {
    promise: ObjectId,
    result: Value,
}

impl Pending {
    fn prepare<H>(
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        address: Address,
        deadline: Option<Deadline>,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let cap = jillclimb_promise_objects::new_capability(host, budget, heap)?;
        let waiter = Waiter {
            buffer: address.buffer,
            byte_offset: address.byte_offset,
            resolve: cap.callbacks.resolve,
            deadline,
        };
        let Some(promise) = Promise::waiting(cap.promise, waiter) else {
            return Err(Fault::InvalidState);
        };
        heap.set_kind(cap.promise, ObjectKind::Promise(promise))?;
        let result = result_object(host, budget, heap, true, Value::Object(cap.promise))?;
        Ok(Self {
            promise: cap.promise,
            result,
        })
    }
}

/// Resolve same-agent waiters immediately in registration order.
/// Primitive resolution never calls guest code between selections.
#[derive(Clone, Copy, Debug)]
pub struct Notify {
    source: Source,
    count: u32,
    message: Option<StringId>,
}

#[derive(Clone, Copy, Debug)]
enum Source {
    Isolated {
        address: Address,
        next: u32,
        end: u32,
        limit: u32,
    },
    Shared {
        remaining: u32,
    },
}

impl Notify {
    pub async fn select<H>(
        cx: &mut Context<'_, H>,
        address: Address,
        limit: u32,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost + BufferHost,
    {
        let (source, count) = match cx.service(address)? {
            Service::Disabled => (Source::Shared { remaining: 0 }, 0),
            Service::Shared(target) => {
                let fresh = || target.place(cx.host, cx.buffers, 4);
                let batch = match pin!(target.agent.notify(cx.host, cx.budget, fresh, limit)).await
                {
                    Ok(batch) => batch,
                    Err(fault) => return Err(fault.widen()),
                };
                if batch.count > batch.local {
                    cx.host.wake_waiters();
                }
                (
                    Source::Shared {
                        remaining: batch.local,
                    },
                    batch.count,
                )
            }
            Service::Isolated => {
                let end = cx.heap.slot_count()?;
                let ObjectKind::ArrayBuffer(id) = cx.heap.kind(address.buffer)? else {
                    return Err(Fault::InvalidState);
                };
                // Growth can publish a new alias after the original buffer
                // has already registered waiters.
                let next = if cx.buffers.owner(id)? == id {
                    address
                        .buffer
                        .index()
                        .checked_add(1)
                        .ok_or(Fault::Overflow)?
                } else {
                    0
                };
                if next > end {
                    return Err(Fault::InvalidState);
                }
                (
                    Source::Isolated {
                        address,
                        next,
                        end,
                        limit,
                    },
                    0,
                )
            }
        };
        Ok(Self {
            source,
            count,
            message: None,
        })
    }

    pub async fn advance<H>(
        mut self,
        cx: &mut Context<'_, H>,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost,
    {
        if let Err(stop) = cx.budget.poll(cx.host) {
            return Err(stop.fault());
        }
        let Some(id) = pin!(self.next(cx)).await? else {
            return Ok(CallStep::Complete(BuiltinStep::Return(Value::Number(
                f64::from(self.count),
            ))));
        };
        let message = if let Some(id) = self.message {
            id
        } else {
            let text = message(Reason::Notify);
            pin!(cx.heap.reserve(cx.host, cx.budget, 1, text.len())).await?;
            let id = cx.heap.intern_str(cx.host, cx.budget, text)?;
            self.message = Some(id);
            id
        };
        let Some(callee) = pin!(cx.wake(id, Reason::Notify)).await? else {
            return Err(Fault::InvalidState);
        };
        Ok(CallStep::Call {
            callee,
            receiver: Value::Undefined,
            args: Arguments::One(Value::String(message)),
            resume: self,
        })
    }

    async fn next<H>(
        &mut self,
        cx: &mut Context<'_, H>,
    ) -> Result<Option<ObjectId>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost,
    {
        match &mut self.source {
            Source::Shared { remaining } => {
                let Some(left) = remaining.checked_sub(1) else {
                    return Ok(None);
                };
                let Some(agent) = cx.agent else {
                    return Err(Fault::InvalidState);
                };
                let token = match pin!(agent.next(cx.host, cx.budget, Delivery::Local)).await {
                    Ok(Some(token)) => token,
                    Ok(None) => return Err(Fault::InvalidState),
                    Err(fault) => return Err(fault.widen()),
                };
                *remaining = left;
                Ok(Some(ObjectId::new(token.get())))
            }
            Source::Isolated {
                address,
                next,
                end,
                limit,
            } => {
                while self.count < *limit && *next < *end {
                    if let Err(stop) = cx.budget.fuel(cx.host, 1).await {
                        return Err(stop.fault());
                    }
                    let slot = *next;
                    *next = next.checked_add(1).ok_or(Fault::Overflow)?;
                    let Some(ObjectKind::Promise(promise)) = cx.heap.object_at(slot)? else {
                        continue;
                    };
                    let Some(waiter) = promise.waiter() else {
                        continue;
                    };
                    if waiter.byte_offset != address.byte_offset {
                        continue;
                    }
                    // Two fixed SharedArrayBuffer objects may cover the
                    // same local word after WebAssembly memory grows.
                    if waiter.buffer != address.buffer {
                        let ObjectKind::ArrayBuffer(left) = cx.heap.kind(waiter.buffer)? else {
                            return Err(Fault::InvalidState);
                        };
                        let ObjectKind::ArrayBuffer(right) = cx.heap.kind(address.buffer)? else {
                            return Err(Fault::InvalidState);
                        };
                        if cx.buffers.owner(left)? != cx.buffers.owner(right)? {
                            continue;
                        }
                    }
                    self.count = self.count.checked_add(1).ok_or(Fault::Overflow)?;
                    return Ok(Some(ObjectId::new(slot)));
                }
                Ok(None)
            }
        }
    }
}

/// The next atomic timeout, without changing a guest object.
pub enum NextTimeout {
    Idle,
    PendingAt(i64),
    Due(ObjectId),
}

/// The oldest registration wins ties across the whole realm. Clock
/// queries occur only on the embedder's explicit poll of a live timer.
pub async fn poll<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    agent: Option<&Agent<'_>>,
) -> Result<NextTimeout, Fault<H::Error>>
where
    H: HeapHost + ClockHost<<H as Host>::Error>,
{
    if let Err(stop) = budget.poll(host) {
        return Err(stop.fault());
    }
    if budget.used(Resource::Jobs) == 0 {
        return Ok(NextTimeout::Idle);
    }
    let mut next = None;
    for slot in 0..heap.slot_count()? {
        if let Err(stop) = budget.fuel(host, 1).await {
            return Err(stop.fault());
        }
        let Some(ObjectKind::Promise(promise)) = heap.object_at(slot)? else {
            continue;
        };
        let Some(deadline) = promise.waiter().and_then(|waiter| waiter.deadline) else {
            continue;
        };
        if let Some(agent) = agent {
            let Some(token) = NonZeroU32::new(slot) else {
                return Err(Fault::InvalidState);
            };
            match agent.selected(host, budget, token).await {
                Ok(true) => continue,
                Ok(false) => {}
                Err(fault) => return Err(fault.widen()),
            }
        }
        if next.is_none_or(|(at, _)| deadline < at) {
            next = Some((deadline, slot));
        }
    }
    let Some((at, slot)) = next else {
        if let Err(stop) = budget.poll(host) {
            return Err(stop.fault());
        }
        return Ok(NextTimeout::Idle);
    };
    let now = pin!(jillclimb_clock::now(host, budget)).await?;
    if now.as_millis() < at.as_millis() {
        Ok(NextTimeout::PendingAt(at.as_millis()))
    } else {
        Ok(NextTimeout::Due(ObjectId::new(slot)))
    }
}

/// Release a single pending registration. The caller holds the realm
/// lease and invokes this intrinsic resolver with a primitive immediately.
/// The resolver cannot call guest code or assimilate a thenable.
fn wake<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    id: ObjectId,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost,
{
    let ObjectKind::Promise(mut promise) = heap.kind(id)? else {
        return Err(Fault::InvalidState);
    };
    let Some(waiter) = promise.waiter() else {
        return Err(Fault::InvalidState);
    };
    let ObjectKind::PromiseFunction(Function::Resolve(pair)) = heap.kind(waiter.resolve)? else {
        return Err(Fault::InvalidState);
    };
    if pair != Promise::new(id).1 {
        return Err(Fault::InvalidState);
    }
    heap.transition(host, budget, id, |budget| {
        promise.wake(budget, pair)?;
        Ok(ObjectKind::Promise(promise))
    })?;
    Ok(waiter.resolve)
}

async fn deadline<H, E>(
    host: &H,
    budget: &mut Budget,
    delay: f64,
) -> Result<Option<Deadline>, Fault<E>>
where
    H: jillclimb_policy::Cancellation + ClockHost<E>,
    E: core::error::Error + Send + 'static,
{
    if !delay.is_finite() {
        return Ok(None);
    }
    if delay <= 0.0 {
        return Err(Fault::InvalidState);
    }
    let now = pin!(jillclimb_clock::now(host, budget)).await?.as_millis();
    // Pad a fractional delay up to the next millisecond. Add as integers
    // so even subnormal delays at a large epoch cannot round down.
    let duration = jillclimb_binary::to_integer_saturating(jillclimb_math::ceil(delay));
    let at = now.saturating_add(duration);
    Ok(Some(
        Deadline::from_millis(at).unwrap_or(Deadline::BEYOND_CLOCK),
    ))
}

/// The guest primitive used for both synchronous and asynchronous completion.
pub const fn message(reason: Reason) -> &'static str {
    match reason {
        Reason::Notify => "ok",
        Reason::Timeout => "timed-out",
    }
}

fn immediate<H>(cx: &mut Context<'_, H>, message: &str) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost + BufferHost,
{
    let mut batch = cx.heap.batch();
    let value = Value::String(batch.intern_str(cx.host, cx.budget, message)?);
    let result = result_object(cx.host, cx.budget, &mut batch, false, value)?;
    cx.budget.check(cx.host)?;
    batch.commit();
    Ok(result)
}

fn result_object<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    pending: bool,
    value: Value,
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
{
    let prototype = heap.intrinsic(Intrinsic::ObjectPrototype)?;
    let object = heap.create_object(host, budget, ObjectKind::Ordinary, Some(prototype))?;
    for (name, data) in [("async", Value::Boolean(pending)), ("value", value)] {
        let key = PropertyKey::String(heap.intern_str(host, budget, name)?);
        if !heap.define(host, budget, object, key, Descriptor::data(data).into())? {
            return Err(Fault::InvalidState);
        }
    }
    Ok(Value::Object(object))
}

// A wake can precede the subscription or be spurious. Only the
// registration and the authorized clock determine a guest result.
async fn suspend<H>(
    host: &H,
    budget: &mut Budget,
    signal: WaitSignal<'_>,
    at: Option<i64>,
    recheck: impl Fn() -> Result<(), Fault<Infallible>>,
) -> Result<(), Fault<H::Error>>
where
    H: BufferHost + ClockHost<<H as Host>::Error>,
{
    loop {
        if let Err(stop) = budget.fuel(host, 1).await {
            return Err(stop.fault());
        }
        if let Err(fault) = recheck() {
            return Err(fault.widen());
        }
        if signal.notified() {
            return Ok(());
        }
        if pin!(budget.host_call(host, || host.suspend(signal, at)))
            .await?
            .is_none()
        {
            return Err(Fault::MissingCapability(Capability::AtomicWait));
        }
        if let Err(fault) = recheck() {
            return Err(fault.widen());
        }
        if signal.notified() {
            return Ok(());
        }
        if let Some(at) = at
            && pin!(jillclimb_clock::now(host, budget)).await?.as_millis() >= at
        {
            return Ok(());
        }
        // Even an always-ready service with unlimited fuel cannot
        // monopolize the executor by returning spurious wakes.
        let mut first = true;
        poll_fn(|cx| {
            if first {
                first = false;
                cx.waker().wake_by_ref();
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        })
        .await;
    }
}
