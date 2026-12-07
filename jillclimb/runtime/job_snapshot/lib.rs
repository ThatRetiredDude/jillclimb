//! Promise records span heap slots and per-realm job storage. The header
//! preserves capacity for reproducible growth and accounting. Ordered
//! records contain only guest handles. Private links are rebuilt locally.
#![no_std]
#![forbid(unsafe_code)]

use jillclimb_await_pair::Handlers;
use jillclimb_heap::{AsyncGenerator, Heap, HeapHost, ObjectKind};
use jillclimb_jobs::{
    Callback, Callbacks, Capture, Function, Job, JobHost, Jobs, Promise, Reactions, Restore,
    Settlement,
};
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_promise_elements::{Element, Kind, Link};
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError, Writer};
use jillclimb_value::{BigIntId, ObjectId, RealmId, Value};

/// Precedes a ready job tag only for a non-primary realm. Dormant
/// reactions have no captured realm until the promise settles.
const REALM_PREFIX: u8 = 255;

/// A group owns each link exclusively. A strictly decreasing traversal
/// cannot visit a link twice. Equal totals exclude disconnected records
/// without a scratch allocation or a repeated walk from every element.
#[derive(Default)]
struct Chains {
    found: u32,
    linked: u32,
    required_pairs: u32,
    pairs: u32,
    paired: Option<ObjectId>,
}

impl Chains {
    fn visit<H, R>(
        &mut self,
        input: &mut Decoder<'_, H, R>,
        heap: &Heap<H>,
        first: Element,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        H: HeapHost,
        R: Reader,
    {
        self.found = self.found.checked_add(1).ok_or(SnapshotError::Invalid)?;
        let Link::Head(group) = first.link else {
            return Ok(());
        };
        if group.callback.index() >= first.id.index() {
            return Err(SnapshotError::Invalid);
        }
        require_callable(heap, group.callback)?;
        let mut id = group.last;
        loop {
            input.work(1)?;
            self.linked = self.linked.checked_add(1).ok_or(SnapshotError::Invalid)?;
            if group.kind == Kind::AllSettled {
                self.required_pairs = self
                    .required_pairs
                    .checked_add(1)
                    .ok_or(SnapshotError::Invalid)?;
            }
            let item = element(heap, id)?;
            if item.first() != first.id
                || matches!(
                    (group.kind, item.result),
                    (Kind::All, Some(Err(_))) | (Kind::Any, Some(Ok(_)))
                )
            {
                return Err(SnapshotError::Invalid);
            }
            if id == first.id {
                return Ok(());
            }
            id = item.previous().ok_or(SnapshotError::Invalid)?;
        }
    }

    /// Both callbacks are issued in one batch. In heap order the
    /// secondary callbacks therefore refer to strictly increasing owners.
    fn pair<H, E>(
        &mut self,
        heap: &Heap<H>,
        id: ObjectId,
        primary: ObjectId,
    ) -> Result<(), SnapshotError<H::Error, E>>
    where
        H: HeapHost,
    {
        let first = element(heap, primary)?.first();
        if primary.index() >= id.index()
            || self.paired.is_some_and(|p| p.index() >= primary.index())
            || !matches!(element(heap,first)?.link, Link::Head(group) if group.kind == Kind::AllSettled)
        {
            return Err(SnapshotError::Invalid);
        }
        self.paired = Some(primary);
        self.pairs = self.pairs.checked_add(1).ok_or(SnapshotError::Invalid)?;
        Ok(())
    }
}

pub fn write_snapshot<H, W>(
    out: &mut Encoder<'_, H, W>,
    heap: &Heap<H>,
    jobs: &Jobs<H>,
) -> Result<(), SnapshotError<H::Error, W::Error>>
where
    H: HeapHost + JobHost,
    W: Writer,
{
    out.size(jobs.capacity())?;
    let mut ready = jobs.ready_jobs();
    out.u32(ready.count())?;
    while let Some(queued) = ready.next(jobs)? {
        if queued.realm != RealmId::PRIMARY {
            out.u8(REALM_PREFIX)?;
            out.u32(queued.realm.index())?;
        }
        match queued.job {
            Job::Reaction { promise, reactions } => {
                out.u8(0)?;
                out.u32(promise.index())?;
                write_reactions(out, reactions)?;
            }
            Job::Thenable {
                resolver,
                thenable,
                then,
            } => {
                out.u8(1)?;
                out.u32(resolver.promise().index())?;
                out.u32(thenable.index())?;
                out.u32(then.index())?;
            }
        }
    }
    let slot_count = heap.slot_count()?;
    for slot in 0..slot_count {
        out.work(1)?;
        let kind = heap.object_at(slot)?;
        if let Some(ObjectKind::AsyncGenerator(
            AsyncGenerator::Executing(requests) | AsyncGenerator::Draining(requests),
        )) = kind
        {
            requests.write_snapshot(out, jobs, ObjectId::new(slot))?;
        }
        let Some(ObjectKind::Promise(promise)) = kind else {
            continue;
        };
        if !promise.valid_idle(ObjectId::new(slot), slot_count) {
            return Err(SnapshotError::Invalid);
        }
        let mut dormant = promise.dormant();
        if dormant.count() == 0 {
            continue;
        }
        out.u32(dormant.count())?;
        while let Some(job) = dormant.next(jobs)? {
            let Job::Reaction { promise, reactions } = job else {
                return Err(SnapshotError::Invalid);
            };
            if promise.index() != slot {
                return Err(SnapshotError::Invalid);
            }
            write_reactions(out, reactions)?;
        }
    }
    Ok(())
}

/// Link the freshly decoded, unpublished heap. If any section fails the
/// caller discards that heap. A callback may reference only a callable
/// guest object, never a host binding taken from the stream.
pub async fn read_snapshot<H, R>(
    host: &H,
    budget: &mut Budget,
    input: &mut Decoder<'_, H, R>,
    heap: &mut Heap<H>,
    timers: usize,
    valid_bigint: impl Fn(BigIntId) -> bool,
    is_constructor: impl Fn(
        &mut Decoder<'_, H, R>,
        &Heap<H>,
        ObjectId,
    ) -> Result<bool, SnapshotError<H::Error, R::Error>>,
) -> Result<Jobs<H>, SnapshotError<H::Error, R::Error>>
where
    H: HeapHost + JobHost,
    R: Reader,
{
    Jobs::read_snapshot(host, budget, input, timers, |input, ready, jobs| {
        for _ in 0..ready {
            read_ready(input, heap, jobs)?;
        }
        let slot_count = heap.slot_count()?;
        let mut chains = Chains::default();
        for slot in 0..slot_count {
            input.work(1)?;
            let id = ObjectId::new(slot);
            let kind = heap.object_at(slot)?;
            if let Some(ObjectKind::Promise(mut promise)) = kind {
                let reserved = jobs.open_result(&mut promise);
                if promise.result().is_none() && promise.handled() {
                    let count = input.u32()?;
                    let min_bytes = usize::try_from(count)
                        .ok()
                        .and_then(|n| n.checked_mul(3))
                        .ok_or(SnapshotError::Invalid)?;
                    input.require_remaining(min_bytes)?;
                    for _ in 0..count {
                        jobs.reaction(&mut promise, read_reactions(input, heap, id)?, None)?;
                    }
                    heap.set_kind(id, ObjectKind::Promise(promise))?;
                } else if reserved {
                    heap.set_kind(id, ObjectKind::Promise(promise))?;
                }
                if !promise.valid_idle(id, slot_count) {
                    return Err(SnapshotError::Invalid);
                }
                if let Some(Settlement::Fulfilled(value) | Settlement::Rejected(value)) =
                    promise.result()
                {
                    check_value(heap, value, &valid_bigint).map_err(SnapshotError::link)?;
                }
            } else if let Some(ObjectKind::AsyncGenerator(
                state @ (AsyncGenerator::Executing(_) | AsyncGenerator::Draining(_)),
            )) = kind
            {
                read_requests(input, heap, jobs, id, state, &valid_bigint)?;
            } else if let Some(ObjectKind::PromiseFunction(function)) = kind {
                match function {
                    Function::Resolve(resolver) | Function::Reject(resolver) => {
                        if !resolver.issued(source(heap, resolver.promise())?) {
                            return Err(SnapshotError::Invalid);
                        }
                    }
                    Function::Element(e) => {
                        chains.visit(input, heap, e)?;
                        if e.id != id {
                            return Err(SnapshotError::Invalid);
                        }
                        if let Some(Ok(value) | Err(value)) = e.result {
                            check_value(heap, value, &valid_bigint).map_err(SnapshotError::link)?;
                        }
                    }
                    Function::RejectElement(primary) => chains.pair(heap, id, primary)?,
                    Function::Finally { ctor, callback, .. } => {
                        require_callable(heap, ctor)?;
                        if !is_constructor(input, heap, ctor)? {
                            return Err(SnapshotError::Invalid);
                        }
                        require_callable(heap, callback)?;
                    }
                    Function::Thunk(Settlement::Fulfilled(value) | Settlement::Rejected(value)) => {
                        check_value(heap, value, &valid_bigint).map_err(SnapshotError::link)?;
                    }
                    Function::Executor { id: owner, capture } => {
                        if id != owner {
                            return Err(SnapshotError::Invalid);
                        }
                        if let Capture::Ready(pair) = capture {
                            require_callable(heap, pair.resolve)?;
                            require_callable(heap, pair.reject)?;
                        }
                    }
                }
            } else if matches!(kind, Some(ObjectKind::Await { linked: false, .. })) {
                // The source predates both handlers. Its dormant or ready
                // reaction must have activated the pair before this slot.
                return Err(SnapshotError::Invalid);
            }
        }
        if chains.found != chains.linked || chains.required_pairs != chains.pairs {
            return Err(SnapshotError::Invalid);
        }
        Ok(())
    })
    .await
}

fn read_requests<H, R>(
    input: &mut Decoder<'_, H, R>,
    heap: &mut Heap<H>,
    jobs: &mut Restore<'_, H>,
    id: ObjectId,
    state: AsyncGenerator,
    valid_bigint: &impl Fn(BigIntId) -> bool,
) -> Result<(), SnapshotError<H::Error, R::Error>>
where
    H: HeapHost + JobHost,
    R: Reader,
{
    // Every request creates a fresh capability after receiving its
    // argument. A later request cannot precede an earlier result.
    let mut previous = id;
    let requests = jobs.read_requests(input, id, |value, callbacks| {
        let result = heap.reserve_result(callbacks)?;
        if previous.index() >= result.index() || !jillclimb_heap::predates(value, result) {
            return Err(Fault::InvalidState);
        }
        previous = callbacks.reject;
        check_value(heap, value, valid_bigint)
    })?;
    let state = match state {
        AsyncGenerator::Executing(_) => AsyncGenerator::Executing(requests),
        AsyncGenerator::Draining(_) => AsyncGenerator::Draining(requests),
        AsyncGenerator::SuspendedStart
        | AsyncGenerator::SuspendedYield
        | AsyncGenerator::Completed => return Err(SnapshotError::Invalid),
    };
    heap.set_kind(id, ObjectKind::AsyncGenerator(state))?;
    Ok(())
}

fn write_reactions<H, W>(
    out: &mut Encoder<'_, H, W>,
    reactions: Reactions,
) -> Result<(), SnapshotError<H::Error, W::Error>>
where
    H: Host,
    W: Writer,
{
    for handler in [reactions.fulfilled, reactions.rejected] {
        out.flag(handler.is_some())?;
        if let Some(id) = handler {
            out.u32(id.index())?
        }
    }
    out.flag(reactions.capability.is_some())?;
    if let Some(callbacks) = reactions.capability {
        out.u32(callbacks.resolve.index())?;
        out.u32(callbacks.reject.index())?;
    }
    Ok(())
}

fn read_ready<H, R>(
    input: &mut Decoder<'_, H, R>,
    heap: &mut Heap<H>,
    jobs: &mut Restore<'_, H>,
) -> Result<(), SnapshotError<H::Error, R::Error>>
where
    H: HeapHost + JobHost,
    R: Reader,
{
    let mut tag = input.u8()?;
    let realm = if tag == REALM_PREFIX {
        let realm = RealmId::new(input.u32()?);
        if realm == RealmId::PRIMARY {
            return Err(SnapshotError::Invalid);
        }
        heap.global_scope(realm).map_err(SnapshotError::link)?;
        tag = input.u8()?;
        realm
    } else {
        RealmId::PRIMARY
    };
    let id = ObjectId::new(input.u32()?);
    let mut promise = source(heap, id)?;
    match tag {
        0 => {
            let result = promise.result().ok_or(SnapshotError::Invalid)?;
            let reactions = read_reactions(input, heap, id)?;
            let (handler, _) = reactions.selected(result);
            check_capture(input, heap, realm, id, handler)?;
            jobs.reaction(&mut promise, reactions, Some(realm))
        }
        1 => {
            let thenable = ObjectId::new(input.u32()?);
            heap.check_value(Value::Object(thenable))
                .map_err(SnapshotError::link)?;
            let function = read_callable(input, heap)?;
            check_capture(input, heap, realm, id, Some(function))?;
            let then = Callback { function, realm };
            jobs.thenable(&mut promise, thenable, then)?;
            heap.set_kind(id, ObjectKind::Promise(promise))?;
            Ok(())
        }
        _ => Err(SnapshotError::Invalid),
    }
}

/// A live chain has one possible realm. Revocation can erase its target
/// before or after enqueueing, so only the realm link remains verifiable.
fn check_capture<H, R>(
    input: &mut Decoder<'_, H, R>,
    heap: &Heap<H>,
    captured: RealmId,
    source: ObjectId,
    handler: Option<ObjectId>,
) -> Result<(), SnapshotError<H::Error, R::Error>>
where
    H: HeapHost,
    R: Reader,
{
    let expected = jillclimb_function_realm::job(heap, source, handler, || input.work(1))?;
    if expected.is_some_and(|realm| realm != captured) {
        return Err(SnapshotError::Invalid);
    }
    Ok(())
}

fn read_reactions<H, R>(
    input: &mut Decoder<'_, H, R>,
    heap: &mut Heap<H>,
    source: ObjectId,
) -> Result<Reactions, SnapshotError<H::Error, R::Error>>
where
    H: HeapHost,
    R: Reader,
{
    let fulfilled = if input.flag()? {
        Some(ObjectId::new(input.u32()?))
    } else {
        None
    };
    let rejected = if input.flag()? {
        Some(ObjectId::new(input.u32()?))
    } else {
        None
    };
    let capability = if input.flag()? {
        Some(Callbacks {
            resolve: read_callable(input, heap)?,
            reject: read_callable(input, heap)?,
        })
    } else {
        None
    };
    let reactions = Reactions {
        fulfilled,
        rejected,
        capability,
    };
    if capability.is_none() {
        Handlers::link(heap, source, reactions).map_err(SnapshotError::link)?;
    } else {
        for id in [fulfilled, rejected].into_iter().flatten() {
            require_callable(heap, id)?;
        }
    }
    Ok(reactions)
}

fn read_callable<H, R>(
    input: &mut Decoder<'_, H, R>,
    heap: &Heap<H>,
) -> Result<ObjectId, SnapshotError<H::Error, R::Error>>
where
    H: HeapHost,
    R: Reader,
{
    let id = ObjectId::new(input.u32()?);
    require_callable(heap, id)?;
    Ok(id)
}

fn require_callable<H, C>(heap: &Heap<H>, id: ObjectId) -> Result<(), SnapshotError<H::Error, C>>
where
    H: HeapHost,
{
    SnapshotError::require_link(heap.kind(id).map(ObjectKind::is_callable))
}

fn source<H, C>(heap: &Heap<H>, id: ObjectId) -> Result<Promise, SnapshotError<H::Error, C>>
where
    H: HeapHost,
{
    let ObjectKind::Promise(promise) = heap.kind(id).map_err(SnapshotError::link)? else {
        return Err(SnapshotError::Invalid);
    };
    Ok(promise)
}

fn element<H, E>(heap: &Heap<H>, id: ObjectId) -> Result<Element, SnapshotError<H::Error, E>>
where
    H: HeapHost,
{
    if let ObjectKind::PromiseFunction(Function::Element(item)) =
        heap.kind(id).map_err(SnapshotError::link)?
        && item.id == id
    {
        return Ok(item);
    }
    Err(SnapshotError::Invalid)
}

fn check_value<H>(
    heap: &Heap<H>,
    value: Value,
    valid_bigint: &impl Fn(BigIntId) -> bool,
) -> Result<(), Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_value(value)?;
    if let Value::BigInt(id) = value
        && !valid_bigint(id)
    {
        return Err(Fault::InvalidState);
    }
    Ok(())
}
