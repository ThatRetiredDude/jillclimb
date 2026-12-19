//! Atomic wait results, explicit timers, and agent-local promise resolution.
#![no_std]

use core::convert::Infallible;
use core::future::poll_fn;
use core::pin::pin;
use core::task::Poll;

use jillclimb_atomics::Address;
use jillclimb_buffers::{BufferHost, BufferId, Buffers, WaitService};
use jillclimb_call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use jillclimb_clock::ClockHost;
use jillclimb_heap::{Heap, HeapHost, ObjectKind, PendingGetter};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_jobs::{Deadline, Waiter};
use jillclimb_policy::{Budget, Capability, Fault, Host, Resource, live};
use jillclimb_property::Descriptor;
use jillclimb_realm_lease::Changes;
use jillclimb_shared_wait::{
    Admission, Agent, Delivery, LocalBatch, Participant, Place, Reason, Sleep, WaitSignal,
};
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
    fn service(&self, buffer: ObjectId, offset: usize) -> Result<Service<'a>, Fault<H::Error>> {
        let ObjectKind::ArrayBuffer(id) = self.heap.kind(buffer)? else {
            return Err(Fault::InvalidState);
        };
        let queue = match self.buffers.wait_service(self.host, id) {
            Ok(WaitService::Isolated) => return Ok(Service::Isolated),
            Ok(WaitService::Disabled) => return Ok(Service::Disabled),
            Ok(WaitService::Shared(queue)) => queue,
            Err(fault) => return Err(fault.widen()),
        };
        let Some(agent) = self.agent.filter(|agent| agent.belongs_to(queue)) else {
            return Err(Fault::MissingCapability(Capability::AtomicWait));
        };
        let participant = self.heap.wait_participant(self.budget, agent)?;
        Ok(Service::Shared(Target {
            participant,
            id,
            offset,
        }))
    }

    fn wait_target(
        &self,
        buffer: ObjectId,
        offset: usize,
    ) -> Result<Option<Target<'a>>, Fault<H::Error>> {
        match self.service(buffer, offset)? {
            Service::Disabled => Err(Fault::MissingCapability(Capability::AtomicWait)),
            Service::Isolated => Ok(None),
            Service::Shared(target) => Ok(Some(target)),
        }
    }

    /// Consume a notification or attempt a timeout. A timeout that
    /// loses must leave resolution to the receiving agent's queued job.
    async fn wake(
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
        let wake = self
            .heap
            .prepare_wake(self.host, self.budget, self.buffers, id, waiter)?;
        pin!(wake.consume(self.agent, reason)).await
    }
}

enum Service<'a> {
    Isolated,
    Disabled,
    Shared(Target<'a>),
}

struct Target<'a> {
    participant: Participant<'a>,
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
        buffers.wait_place(host, self.id, self.offset..end)
    }
}

pub enum Outcome {
    NotEqual,
    Equal(Comparison),
}

impl Outcome {
    pub const fn equal(address: Address, expected: u64, delay: f64) -> Self {
        Self::Equal(Comparison {
            address,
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
        cx.heap.check_payer(cx.budget)?;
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
            expected,
            delay,
        } = self;
        let buffer = address.buffer(cx.host, cx.heap, cx.buffers)?;
        let target = cx.wait_target(buffer, address.byte_offset())?;
        let host = cx.host;
        let jobs = usize::from(delay.is_finite() || target.is_some());
        let mut scheduled = cx.budget.reserve(host, live::Jobs, jobs)?;
        // One result, two names, two properties and a promise capability.
        pin!(cx.heap.reserve(host, &mut scheduled, 15, 20)).await?;
        let deadline = pin!(deadline(host, &mut scheduled, delay)).await?;
        let mut batch = cx.heap.batch();
        let cap = jillclimb_promise_objects::new_capability(host, &mut scheduled, &mut batch)?;
        let waiter = Waiter {
            buffer,
            byte_offset: address.byte_offset(),
            resolve: cap.callbacks.resolve,
            deadline,
        };
        let result = result_object(
            host,
            &mut scheduled,
            &mut batch,
            true,
            Value::Object(cap.promise),
        )?;
        let shared = target.map(|target| jillclimb_heap::SharedWait {
            agent: target.participant.agent(),
            width: address.width(),
            expected,
        });
        let registered =
            pin!(batch.publish_waiter(host, scheduled, cx.buffers, waiter, cap.promise, shared))
                .await?;
        match registered {
            Admission::Granted(()) => Ok(BuiltinStep::Return(result)),
            Admission::NotEqual => immediate(cx, NOT_EQUAL).map(BuiltinStep::Return),
            Admission::Full => Ok(BuiltinStep::Error(ErrorKind::Range)),
        }
    }

    async fn park<H>(self, cx: &mut Context<'_, H>) -> Result<Admission<Reason>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + ClockHost<<H as Host>::Error>,
    {
        let Self {
            address,
            expected,
            delay,
        } = self;
        let host = cx.host;
        let buffer = address.buffer(cx.host, cx.heap, cx.buffers)?;
        let target = cx.wait_target(buffer, address.byte_offset())?;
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
                target.place(host, cx.buffers, address.width())
            };
            match pin!(
                target
                    .participant
                    .agent()
                    .sleep(host, cx.budget, fresh, expected)
            )
            .await
            {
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
                target.place(host, cx.buffers, address.width())?;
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
    Isolated(Isolated),
    Shared {
        remaining: PendingGetter<Option<LocalDelivery>>,
    },
}

#[derive(Clone, Copy, Debug)]
struct LocalDelivery {
    buffer: ObjectId,
    offset: usize,
    batch: LocalBatch,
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
        cx.heap.check_payer(cx.budget)?;
        let buffer = address.buffer(cx.host, cx.heap, cx.buffers)?;
        let (source, count) = match cx.service(buffer, address.byte_offset())? {
            Service::Disabled => (
                Source::Shared {
                    remaining: cx.heap.suspend_getter(None)?,
                },
                0,
            ),
            Service::Shared(target) => {
                let fresh = || target.place(cx.host, cx.buffers, 4);
                let batch =
                    match pin!(target.participant.notify(cx.host, cx.budget, fresh, limit)).await {
                        Ok(batch) => batch,
                        Err(fault) => return Err(fault.widen()),
                    };
                if batch.count > batch.local() {
                    cx.host.wake_waiters();
                }
                (
                    Source::Shared {
                        remaining: cx.heap.suspend_getter(batch.deliveries().map(|batch| {
                            LocalDelivery {
                                buffer,
                                offset: address.byte_offset(),
                                batch,
                            }
                        }))?,
                    },
                    batch.count,
                )
            }
            Service::Isolated => {
                let end = cx.heap.slot_count()?;
                let ObjectKind::ArrayBuffer(id) = cx.heap.kind(buffer)? else {
                    return Err(Fault::InvalidState);
                };
                // Growth can publish a new alias after the original buffer
                // has already registered waiters.
                let next = if cx.buffers.owner(id)? == id {
                    buffer.index().checked_add(1).ok_or(Fault::Overflow)?
                } else {
                    0
                };
                if next > end {
                    return Err(Fault::InvalidState);
                }
                let mut selected = Isolated {
                    address,
                    next: None,
                    end,
                    limit,
                };
                if limit != 0 {
                    pin!(selected.find(cx, buffer, next)).await?;
                }
                (Source::Isolated(selected), 0)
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
        cx.heap.check_payer(cx.budget)?;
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
                // The shared count grants delivery from this heap's own
                // queue. Wake checks the agent and backing before removal.
                let Some(local) = remaining.enter(cx.heap)? else {
                    return Ok(None);
                };
                // Batch numbers are unique only inside the selecting queue.
                let Some(target) = cx.wait_target(local.buffer, local.offset)? else {
                    return Err(Fault::InvalidState);
                };
                let agent = target.participant.agent();
                let batch = local.batch;
                let token =
                    match pin!(agent.next(cx.host, cx.budget, Delivery::Selected(batch))).await {
                        Ok(Some(token)) => token,
                        Ok(None) => return Err(Fault::InvalidState),
                        Err(fault) => return Err(fault.widen()),
                    };
                *remaining = cx.heap.suspend_getter(
                    batch
                        .after_one()
                        .map(|batch| LocalDelivery { batch, ..local }),
                )?;
                Ok(Some(cx.heap.wait_promise(cx.budget, agent, token)?))
            }
            Source::Isolated(selected) => {
                let buffer = selected.address.buffer(cx.host, cx.heap, cx.buffers)?;
                let Some(id) = selected.next.take() else {
                    return Ok(None);
                };
                if !selected.matches(cx, buffer, id.index())? {
                    return Err(Fault::InvalidState);
                }
                self.count = self.count.checked_add(1).ok_or(Fault::Overflow)?;
                if self.count < selected.limit {
                    let after = id.index().checked_add(1).ok_or(Fault::Overflow)?;
                    pin!(selected.find(cx, buffer, after)).await?;
                }
                Ok(Some(id))
            }
        }
    }
}

/// Primitive resolution cannot reenter guest code. Find the next live
/// Promise before publishing the current wake, so a copied cursor must
/// still encounter that exact waiter. Each slot is metered once.
#[derive(Clone, Copy, Debug)]
struct Isolated {
    address: Address,
    next: Option<ObjectId>,
    end: u32,
    limit: u32,
}

impl Isolated {
    async fn find<H>(
        &mut self,
        cx: &mut Context<'_, H>,
        buffer: ObjectId,
        start: u32,
    ) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost + BufferHost,
    {
        for slot in start..self.end {
            if let Err(stop) = cx.budget.fuel(cx.host, 1).await {
                return Err(stop.fault());
            }
            if self.matches(cx, buffer, slot)? {
                self.next = Some(ObjectId::new(slot));
                break;
            }
        }
        Ok(())
    }

    fn matches<H>(
        &self,
        cx: &Context<'_, H>,
        buffer: ObjectId,
        slot: u32,
    ) -> Result<bool, Fault<H::Error>>
    where
        H: HeapHost + BufferHost,
    {
        let Some(ObjectKind::Promise(promise)) = cx.heap.object_at(slot)? else {
            return Ok(false);
        };
        let Some(waiter) = promise.waiter() else {
            return Ok(false);
        };
        if waiter.byte_offset != self.address.byte_offset() {
            return Ok(false);
        }
        if waiter.buffer == buffer {
            return Ok(true);
        }
        // Two fixed aliases can cover one local word after Wasm growth.
        let ObjectKind::ArrayBuffer(left) = cx.heap.kind(waiter.buffer)? else {
            return Err(Fault::InvalidState);
        };
        let ObjectKind::ArrayBuffer(right) = cx.heap.kind(buffer)? else {
            return Err(Fault::InvalidState);
        };
        Ok(cx.buffers.owner(left)? == cx.buffers.owner(right)?)
    }
}

/// The next atomic timeout, without changing a guest object.
pub enum NextTimeout<'a, H: HeapHost + BufferHost> {
    Idle,
    PendingAt(i64),
    Due(Ready<'a, H>),
}

/// One observed notification or due timeout. Keep the original heap and
/// agent until consumption. A timeout can still lose under the monitor.
pub struct Ready<'a, H: HeapHost + BufferHost> {
    cx: Context<'a, H>,
    promise: ObjectId,
    reason: Reason,
}

impl<'a, H: HeapHost + BufferHost> Ready<'a, H> {
    async fn prepare(
        cx: Context<'a, H>,
        promise: ObjectId,
        reason: Reason,
    ) -> Result<Self, Fault<H::Error>> {
        pin!(
            cx.heap
                .reserve(cx.host, cx.budget, 1, message(reason).len())
        )
        .await?;
        Ok(Self {
            cx,
            promise,
            reason,
        })
    }

    /// An enrolled realm can poll before creating any guest objects.
    /// Charge the monitor attempt even when its heap is still absent.
    pub async fn remote(
        host: &'a H,
        budget: &'a mut Budget,
        heap: Option<&'a mut Heap<H>>,
        buffers: &'a Buffers<H>,
        agent: &'a Agent<'a>,
    ) -> Result<Option<Self>, Fault<H::Error>> {
        if let Some(heap) = heap.as_ref() {
            heap.wait_participant(budget, agent)?;
        } else {
            agent.payer().check(budget)?;
        }
        let token = match pin!(agent.next(host, budget, Delivery::Remote)).await {
            Ok(Some(token)) => token,
            Ok(None) => return Ok(None),
            Err(fault) => return Err(fault.widen()),
        };
        let cx = Context {
            host,
            budget,
            heap: heap.ok_or(Fault::InvalidState)?,
            buffers,
            agent: Some(agent),
        };
        // An unenrolled heap can pass the first check before another
        // heap registers. A selected token proves the agent now has an
        // owner. Check again before interpreting it as a Promise slot.
        let promise = cx.heap.wait_promise(cx.budget, agent, token)?;
        pin!(Self::prepare(cx, promise, Reason::Notify))
            .await
            .map(Some)
    }

    /// Consume in the selected realm after arming interruption cleanup.
    pub async fn consume(self, changes: &Changes) -> Result<Option<Resolution>, Fault<H::Error>> {
        let Self {
            mut cx,
            promise,
            reason,
        } = self;
        changes.mark();
        let Some(callee) = pin!(cx.wake(promise, reason)).await? else {
            return Ok(None);
        };
        let message = cx.heap.intern_str(cx.host, cx.budget, message(reason))?;
        Ok(Some(Resolution { callee, message }))
    }
}

/// The intrinsic resolver and primitive selected for the same waiter.
pub struct Resolution {
    callee: ObjectId,
    message: StringId,
}

impl Resolution {
    pub const fn into_call(self) -> (ObjectId, StringId) {
        (self.callee, self.message)
    }
}

/// The oldest registration wins ties across the whole realm. Clock
/// queries occur only on the embedder's explicit poll of a live timer.
pub async fn poll<H>(cx: Context<'_, H>) -> Result<NextTimeout<'_, H>, Fault<H::Error>>
where
    H: HeapHost + BufferHost + ClockHost<<H as Host>::Error>,
{
    cx.heap.check_payer(cx.budget)?;
    let host = cx.host;
    let budget = &mut *cx.budget;
    let heap = &*cx.heap;
    let agent = cx.agent;
    if let Some(agent) = agent {
        heap.wait_participant(budget, agent)?;
    }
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
            let token = heap.wait_token(promise.id())?;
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
        Ok(NextTimeout::Due(
            pin!(Ready::prepare(cx, ObjectId::new(slot), Reason::Timeout)).await?,
        ))
    }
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
const fn message(reason: Reason) -> &'static str {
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
