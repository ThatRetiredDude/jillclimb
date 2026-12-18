//! Promise records span heap slots and per-realm job storage. The header
//! preserves capacity for reproducible growth and accounting. Ordered
//! records contain only guest handles. Private links are rebuilt locally.
#![no_std]

use jillclimb_await_pair::Handlers;
use jillclimb_heap::{AsyncGenerator, Heap, HeapHost, ObjectKind};
use jillclimb_jobs::{
    Callback, Callbacks, Capture, Function, Job, JobContext, JobHost, Jobs, Promise, Reactions,
    RealmTarget, Restore, Settlement,
};
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_programs::{CodeId, ScriptOrModule};
use jillclimb_promise_elements::{Element, Kind};
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError, Writer};
use jillclimb_value::{BigIntId, ObjectId, RealmId, StringId, Value};

/// Precedes a ready job tag only for a non-primary realm. Dormant
/// reactions have no captured realm until the promise settles.
const REALM_PREFIX: u8 = 255;
const SOURCE_PREFIX: u8 = 254;

/// Forward references into previously restored interpreter stores.
pub struct Links<B, S> {
    pub valid_bigint: B,
    pub resolve: S,
}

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
        let Some(group) = first.group() else {
            return Ok(());
        };
        if group.callback.index() >= first.id().index() {
            return Err(SnapshotError::Invalid);
        }
        require_callable(heap, group.callback)?;
        let mut id = group.last;
        loop {
            input.check()?;
            self.linked = self.linked.checked_add(1).ok_or(SnapshotError::Invalid)?;
            if group.kind == Kind::AllSettled {
                self.required_pairs = self
                    .required_pairs
                    .checked_add(1)
                    .ok_or(SnapshotError::Invalid)?;
            }
            let item = element(heap, id)?;
            if item.first() != first.id()
                || matches!(
                    (group.kind, item.result()),
                    (Kind::All, Some(Err(_))) | (Kind::Any, Some(Ok(_)))
                )
            {
                return Err(SnapshotError::Invalid);
            }
            if id == first.id() {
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
            || !matches!(element(heap,first)?.group(), Some(group) if group.kind == Kind::AllSettled)
        {
            return Err(SnapshotError::Invalid);
        }
        self.paired = Some(primary);
        self.pairs = self.pairs.checked_add(1).ok_or(SnapshotError::Invalid)?;
        Ok(())
    }
}

enum Ready {
    Reaction,
    Thenable,
    Import { typed: bool },
    Imported,
    ImportReaction,
}

impl Ready {
    /// An unprefixed job was issued in the primary realm.
    fn read<H, R>(
        input: &mut Decoder<'_, H, R>,
        heap: &Heap<H>,
        resolve: &impl Fn(CodeId) -> Result<Option<ScriptOrModule>, Fault<H::Error>>,
    ) -> Result<(Self, JobContext), SnapshotError<H::Error, R::Error>>
    where
        H: HeapHost,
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
        let source = if tag == SOURCE_PREFIX {
            let code = CodeId(input.u32()?);
            let source = resolve(code)
                .map_err(SnapshotError::link)?
                .ok_or(SnapshotError::Invalid)?;
            if source.code() != code {
                return Err(SnapshotError::Invalid);
            }
            tag = input.u8()?;
            Some(source)
        } else {
            None
        };
        let kind = match tag {
            0 => Self::Reaction,
            1 => Self::Thenable,
            2 => Self::Import { typed: false },
            5 => Self::Import { typed: true },
            3 => Self::Imported,
            4 => Self::ImportReaction,
            _ => return Err(SnapshotError::Invalid),
        };
        if source.is_some() && matches!(kind, Self::Import { .. } | Self::Imported) {
            return Err(SnapshotError::Invalid);
        }
        Ok((kind, JobContext { realm, source }))
    }

    /// Use the same write sites for the three fixed-width records to keep
    /// wide codec or host errors from accumulating native stack slots.
    fn write<H, W>(
        out: &mut Encoder<'_, H, W>,
        job: Job,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        H: Host,
        W: Writer,
    {
        let (tag, fields) = match job {
            Job::Reaction { promise, reactions } => {
                out.u8(0)?;
                out.u32(promise.index())?;
                return write_reactions(out, reactions);
            }
            Job::Thenable {
                resolver,
                thenable,
                then,
            } => (
                1,
                [resolver.promise().index(), thenable.index(), then.index()],
            ),
            Job::Import(request) => (
                if request.name.module_type.is_some() {
                    5
                } else {
                    2
                },
                [
                    request.promise.index(),
                    request.referrer,
                    request.name.specifier.index(),
                ],
            ),
            Job::Imported { promise, result } => {
                out.u8(3)?;
                out.u32(promise.index())?;
                out.flag(result.is_ok())?;
                return match result {
                    Ok(namespace) => out.u32(namespace.index()),
                    Err(reason) => out.value(reason),
                };
            }
            Job::ImportReaction(reaction) => (
                4,
                [
                    reaction.evaluation.index(),
                    reaction.promise.index(),
                    reaction.namespace.index(),
                ],
            ),
        };
        out.u8(tag)?;
        for field in fields {
            out.u32(field)?;
        }
        if let Job::Import(request) = job
            && let Some(t) = request.name.module_type
        {
            out.u32(t.index())?;
        }
        Ok(())
    }
}

/// The header and ready FIFO precede all per-object reactions and
/// requests. Keep traversal state local to each phase.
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
        if queued.context.realm != RealmId::PRIMARY {
            out.u8(REALM_PREFIX)?;
            out.u32(queued.context.realm.index())?;
        }
        if let Some(source) = queued.context.source {
            out.u8(SOURCE_PREFIX)?;
            out.u32(source.code().0)?;
        }
        Ready::write(out, queued.job)?;
    }
    let slot_count = heap.slot_count()?;
    for slot in 0..slot_count {
        out.check()?;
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
            match job {
                Job::Reaction { promise, reactions } => {
                    if promise.index() != slot {
                        return Err(SnapshotError::Invalid);
                    }
                    write_reactions(out, reactions)?;
                }
                Job::ImportReaction(reaction) => {
                    if reaction.evaluation.index() != slot {
                        return Err(SnapshotError::Invalid);
                    }
                    // Ordinary dormant records begin with a 0/1 handler flag.
                    out.u8(4)?;
                    out.u32(reaction.promise.index())?;
                    out.u32(reaction.namespace.index())?;
                }
                Job::Thenable { .. } | Job::Import(_) | Job::Imported { .. } => {
                    return Err(SnapshotError::Invalid);
                }
            }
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
    links: Links<
        impl Fn(BigIntId) -> bool,
        impl Fn(CodeId) -> Result<Option<ScriptOrModule>, Fault<H::Error>>,
    >,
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
    let Links {
        valid_bigint,
        resolve,
    } = links;
    Jobs::read_snapshot(host, budget, input, timers, |input, ready, jobs| {
        if ready != 0 {
            heap.index_job_realms(input)?;
        }
        for _ in 0..ready {
            read_ready(input, heap, jobs, &valid_bigint, &resolve)?;
        }
        let slot_count = heap.slot_count()?;
        let mut chains = Chains::default();
        let mut first_unlinked = slot_count;
        let mut last_unlinked = 0;
        for slot in 0..slot_count {
            input.check()?;
            let id = ObjectId::new(slot);
            let kind = heap.object_at(slot)?;
            if let Some(ObjectKind::Promise(mut promise)) = kind {
                read_dormant(input, heap, jobs, id, &mut promise)?;
                if promise.unlinked_import() {
                    first_unlinked = first_unlinked.min(slot);
                    last_unlinked = slot;
                } else if !promise.valid_idle(id, slot_count) {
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
                        if e.id() != id {
                            return Err(SnapshotError::Invalid);
                        }
                        if let Some(Ok(value) | Err(value)) = e.result() {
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
        // A dormant reaction can own an import allocated before its module.
        // Check those owners after every dormant list has been restored.
        if first_unlinked < slot_count {
            for slot in first_unlinked..=last_unlinked {
                input.check()?;
                if let Some(ObjectKind::Promise(promise)) = heap.object_at(slot)?
                    && !promise.valid_idle(ObjectId::new(slot), slot_count)
                {
                    return Err(SnapshotError::Invalid);
                }
            }
        }
        Ok(())
    })
    .await
}

fn read_dormant<H, R>(
    input: &mut Decoder<'_, H, R>,
    heap: &mut Heap<H>,
    jobs: &mut Restore<'_, H>,
    id: ObjectId,
    promise: &mut Promise,
) -> Result<(), SnapshotError<H::Error, R::Error>>
where
    H: HeapHost + JobHost,
    R: Reader,
{
    let reserved = jobs.open_result(promise);
    if promise.result().is_none() && promise.handled() {
        let count = input.u32()?;
        let min_bytes = usize::try_from(count)
            .ok()
            .and_then(|n| n.checked_mul(3))
            .ok_or(SnapshotError::Invalid)?;
        input.require_remaining(min_bytes)?;
        for _ in 0..count {
            match input.u8()? {
                tag @ (0 | 1) => {
                    let reactions = read_reactions(input, heap, id, tag == 1)?;
                    jobs.reaction(promise, reactions, None)?;
                }
                4 if heap.realm_of(id)? == RealmId::PRIMARY => {
                    read_import_reaction(input, heap, jobs, promise, None)?
                }
                _ => return Err(SnapshotError::Invalid),
            }
        }
        heap.set_kind(id, ObjectKind::Promise(*promise))?;
    } else if reserved {
        heap.set_kind(id, ObjectKind::Promise(*promise))?;
    }
    Ok(())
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
    let (fulfilled, rejected, capability) = match reactions {
        Reactions::Then {
            fulfilled,
            rejected,
            capability,
        } => (fulfilled, rejected, Some(capability)),
        Reactions::Await {
            fulfilled,
            rejected,
        } => (Some(fulfilled), Some(rejected), None),
    };
    for handler in [fulfilled, rejected] {
        out.flag(handler.is_some())?;
        if let Some(id) = handler {
            out.u32(id.index())?
        }
    }
    out.flag(capability.is_some())?;
    if let Some(callbacks) = capability {
        out.u32(callbacks.resolve.index())?;
        out.u32(callbacks.reject.index())?;
    }
    Ok(())
}

fn read_ready<H, R>(
    input: &mut Decoder<'_, H, R>,
    heap: &mut Heap<H>,
    jobs: &mut Restore<'_, H>,
    valid_bigint: &impl Fn(BigIntId) -> bool,
    resolve: &impl Fn(CodeId) -> Result<Option<ScriptOrModule>, Fault<H::Error>>,
) -> Result<(), SnapshotError<H::Error, R::Error>>
where
    H: HeapHost + JobHost,
    R: Reader,
{
    let (tag, context) = Ready::read(input, heap, resolve)?;
    let realm = context.realm;
    let id = ObjectId::new(input.u32()?);
    let mut promise = source(heap, id)?;
    if matches!(
        tag,
        Ready::Import { .. } | Ready::Imported | Ready::ImportReaction
    ) && (realm != RealmId::PRIMARY || heap.realm_of(id)? != RealmId::PRIMARY)
    {
        return Err(SnapshotError::Invalid);
    }
    match tag {
        Ready::Reaction => {
            let result = promise.result().ok_or(SnapshotError::Invalid)?;
            let fulfilled = input.flag()?;
            let reactions = read_reactions(input, heap, id, fulfilled)?;
            let target = reactions.selected(result).realm_target(id);
            check_capture(input, heap, realm, target)?;
            return jobs.reaction(&mut promise, reactions, Some(context));
        }
        Ready::Thenable => {
            let thenable = ObjectId::new(input.u32()?);
            heap.check_value(Value::Object(thenable))
                .map_err(SnapshotError::link)?;
            let function = read_callable(input, heap)?;
            let target = RealmTarget::Handler {
                source: id,
                function,
            };
            check_capture(input, heap, realm, target)?;
            let then = Callback { function, realm };
            jobs.thenable(&mut promise, thenable, then, context.source)?;
        }
        Ready::Import { typed } => {
            // The VM verifies the referrer against its retained programs.
            let referrer = input.u32()?;
            let specifier = StringId::new(input.u32()?);
            heap.string(specifier).map_err(SnapshotError::link)?;
            let mut name = jillclimb_value::ModuleName::source(specifier);
            if typed {
                let value = StringId::new(input.u32()?);
                heap.string(value).map_err(SnapshotError::link)?;
                name.module_type = Some(value);
            }
            jobs.import(&mut promise, referrer, name)?;
        }
        Ready::Imported => {
            let result = if input.flag()? {
                Ok(read_namespace(input, heap)?)
            } else {
                let reason = input.value()?;
                check_value(heap, reason, valid_bigint).map_err(SnapshotError::link)?;
                Err(reason)
            };
            jobs.imported(&mut promise, result)?;
        }
        Ready::ImportReaction => {
            return read_import_reaction(input, heap, jobs, &mut promise, Some(context));
        }
    }
    heap.set_kind(id, ObjectKind::Promise(promise))?;
    Ok(())
}

fn read_import_reaction<H, R>(
    input: &mut Decoder<'_, H, R>,
    heap: &mut Heap<H>,
    jobs: &mut Restore<'_, H>,
    evaluation: &mut Promise,
    ready: Option<JobContext>,
) -> Result<(), SnapshotError<H::Error, R::Error>>
where
    H: HeapHost + JobHost,
    R: Reader,
{
    let id = ObjectId::new(input.u32()?);
    let namespace = read_namespace(input, heap)?;
    let mut promise = source(heap, id)?;
    if heap.realm_of(id)? != RealmId::PRIMARY {
        return Err(SnapshotError::Invalid);
    }
    // The module scope and load history are checked together once all
    // stores exist. The owner can link exactly once, even across lists.
    jobs.import_reaction(&mut promise, evaluation, namespace, ready)?;
    heap.set_kind(id, ObjectKind::Promise(promise))?;
    Ok(())
}

fn read_namespace<H, R>(
    input: &mut Decoder<'_, H, R>,
    heap: &Heap<H>,
) -> Result<ObjectId, SnapshotError<H::Error, R::Error>>
where
    H: HeapHost,
    R: Reader,
{
    let id = ObjectId::new(input.u32()?);
    if !matches!(
        heap.kind(id).map_err(SnapshotError::link)?,
        ObjectKind::ModuleNamespace { .. }
    ) || heap.realm_of(id)? != RealmId::PRIMARY
    {
        return Err(SnapshotError::Invalid);
    }
    Ok(id)
}

/// A live chain has one possible realm. Revocation can erase its target
/// before or after enqueueing, so only the realm link remains verifiable.
fn check_capture<H, R>(
    input: &mut Decoder<'_, H, R>,
    heap: &Heap<H>,
    captured: RealmId,
    target: RealmTarget,
) -> Result<(), SnapshotError<H::Error, R::Error>>
where
    H: HeapHost,
    R: Reader,
{
    let expected = if let RealmTarget::Handler { function, .. } = target
        && !matches!(
            heap.object_at(function.index())?,
            Some(ObjectKind::Await { .. })
        ) {
        input.check()?;
        heap.indexed_job_realm(function)?
    } else {
        jillclimb_function_realm::job(heap, target, || input.check())?
    };
    if expected.is_some_and(|realm| realm != captured) {
        return Err(SnapshotError::Invalid);
    }
    Ok(())
}

fn read_reactions<H, R>(
    input: &mut Decoder<'_, H, R>,
    heap: &mut Heap<H>,
    source: ObjectId,
    fulfilled: bool,
) -> Result<Reactions, SnapshotError<H::Error, R::Error>>
where
    H: HeapHost,
    R: Reader,
{
    let fulfilled = if fulfilled {
        Some(ObjectId::new(input.u32()?))
    } else {
        None
    };
    let rejected = if input.flag()? {
        Some(ObjectId::new(input.u32()?))
    } else {
        None
    };
    if !input.flag()? {
        return Handlers::link(heap, source, fulfilled, rejected).map_err(SnapshotError::link);
    }
    let capability = Callbacks {
        resolve: read_callable(input, heap)?,
        reject: read_callable(input, heap)?,
    };
    for id in [fulfilled, rejected].into_iter().flatten() {
        require_callable(heap, id)?;
    }
    Ok(Reactions::Then {
        fulfilled,
        rejected,
        capability,
    })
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
        && item.id() == id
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
