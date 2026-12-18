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
use jillclimb_policy::{Budget, Fault, Host, Resource};
use jillclimb_programs::{CodeId, ScriptOrModule};
use jillclimb_promise_elements::{Element, Kind};
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError, Writer};
use jillclimb_value::{BigIntId, ObjectId, RealmId, StringId, Value};

/// Precedes a ready job tag only for a non-primary realm. Dormant
/// reactions have no captured realm until the promise settles.
const REALM_PREFIX: u8 = 255;
const SOURCE_PREFIX: u8 = 254;
/// Ordinary reactions begin with a 0/1 handler flag. Disposal needs
/// neither a handler nor a callable result capability.
const DISPOSAL: u8 = 2;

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
        let mut tag = input.named_u8("kind")?;
        let realm = if tag == REALM_PREFIX {
            let realm = RealmId::new(input.named_u32("realm_id")?);
            if realm == RealmId::PRIMARY {
                return Err(SnapshotError::Invalid);
            }
            heap.global_scope(realm).map_err(SnapshotError::link)?;
            tag = input.named_u8("prefixed_kind")?;
            realm
        } else {
            RealmId::PRIMARY
        };
        let source = if tag == SOURCE_PREFIX && !input.legacy_jobs() {
            let code = CodeId(input.named_u32("source_id")?);
            let source = resolve(code)
                .map_err(SnapshotError::link)?
                .ok_or(SnapshotError::Invalid)?;
            if source.code() != code {
                return Err(SnapshotError::Invalid);
            }
            tag = input.named_u8("sourced_kind")?;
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
        kind: &'static str,
        job: Job,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        H: Host,
        W: Writer,
    {
        let (tag, fields) = match job {
            Job::Reaction { promise, reactions } => {
                out.named_u8(kind, 0)?;
                out.named_u32("promise_id", promise.index())?;
                return write_reactions(out, reactions, false);
            }
            Job::Thenable {
                resolver,
                thenable,
                then,
            } => (
                1,
                [
                    ("promise_id", resolver.promise().index()),
                    ("thenable_id", thenable.index()),
                    ("then_id", then.index()),
                ],
            ),
            Job::Import(request) => (
                if request.name.module_type.is_some() {
                    5
                } else {
                    2
                },
                [
                    ("promise_id", request.promise.index()),
                    ("referrer", request.referrer),
                    ("specifier", request.name.specifier.index()),
                ],
            ),
            Job::Imported { promise, result } => {
                out.named_u8(kind, 3)?;
                out.named_u32("promise_id", promise.index())?;
                out.named_flag("resolved", result.is_ok())?;
                return match result {
                    Ok(namespace) => out.named_u32("namespace_id", namespace.index()),
                    Err(reason) => out.named_value("rejection", reason),
                };
            }
            Job::ImportReaction(reaction) => (
                4,
                [
                    ("promise_id", reaction.evaluation.index()),
                    ("result_promise_id", reaction.promise.index()),
                    ("namespace_id", reaction.namespace.index()),
                ],
            ),
        };
        out.named_u8(kind, tag)?;
        for (name, field) in fields {
            out.named_u32(name, field)?;
        }
        if let Job::Import(request) = job
            && let Some(t) = request.name.module_type
        {
            out.named_u32("module_type", t.index())?;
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
    out.begin("jobs")?;
    out.named_size("capacity", jobs.capacity())?;
    let mut ready = jobs.ready_jobs();
    out.named_u32("ready_count", ready.count())?;
    while let Some(queued) = ready.next(jobs)? {
        out.begin("job")?;
        let mut kind = "kind";
        if queued.context.realm != RealmId::PRIMARY {
            out.named_u8(kind, REALM_PREFIX)?;
            out.named_u32("realm_id", queued.context.realm.index())?;
            kind = "prefixed_kind";
        }
        if let Some(source) = queued.context.source {
            out.named_u8(kind, SOURCE_PREFIX)?;
            out.named_u32("source_id", source.code().0)?;
            kind = "sourced_kind";
        }
        Ready::write(out, kind, queued.job)?;
        out.end()?;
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
        if !promise.valid_idle(ObjectId::new(slot), out.spent_fuel()) {
            return Err(SnapshotError::Invalid);
        }
        let mut dormant = promise.dormant();
        if dormant.count() == 0 {
            continue;
        }
        out.begin("queue")?;
        out.named_u32("reaction_count", dormant.count())?;
        while let Some(job) = dormant.next(jobs)? {
            out.begin("reaction")?;
            match job {
                Job::Reaction { promise, reactions } => {
                    if promise.index() != slot {
                        return Err(SnapshotError::Invalid);
                    }
                    write_reactions(out, reactions, true)?;
                }
                Job::ImportReaction(reaction) => {
                    if reaction.evaluation.index() != slot {
                        return Err(SnapshotError::Invalid);
                    }
                    // Ordinary dormant records begin with a 0/1 handler flag.
                    out.named_u8("kind", 4)?;
                    out.named_u32("result_promise_id", reaction.promise.index())?;
                    out.named_u32("namespace_id", reaction.namespace.index())?;
                }
                Job::Thenable { .. } | Job::Import(_) | Job::Imported { .. } => {
                    return Err(SnapshotError::Invalid);
                }
            }
            out.end()?;
        }
        out.end()?;
    }
    out.end()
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
            input.begin("job")?;
            read_ready(input, heap, jobs, &valid_bigint, &resolve)?;
            input.end()?;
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
                if promise.unlinked_reaction() {
                    first_unlinked = first_unlinked.min(slot);
                    last_unlinked = slot;
                } else if !promise.valid_idle(id, input.expected(Resource::Fuel)) {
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
        // An import or disposal result can predate the promise it awaits.
        // Check those owners after every dormant list has been restored.
        if first_unlinked < slot_count {
            for slot in first_unlinked..=last_unlinked {
                input.check()?;
                if let Some(ObjectKind::Promise(promise)) = heap.object_at(slot)?
                    && !promise.valid_idle(ObjectId::new(slot), input.expected(Resource::Fuel))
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
        input.begin("queue")?;
        let count = input.named_u32("reaction_count")?;
        let min_bytes = usize::try_from(count)
            .ok()
            .and_then(|n| n.checked_mul(3))
            .ok_or(SnapshotError::Invalid)?;
        input.require_remaining(min_bytes)?;
        for _ in 0..count {
            input.begin("reaction")?;
            match input.named_u8("kind")? {
                tag @ (0 | 1 | DISPOSAL) => {
                    let reactions = read_reactions(input, heap, id, tag)?;
                    jobs.reaction(promise, reactions, None)?;
                }
                4 if heap.realm_of(id)? == RealmId::PRIMARY => {
                    read_import_reaction(input, heap, jobs, promise, None)?
                }
                _ => return Err(SnapshotError::Invalid),
            }
            input.end()?;
        }
        input.end()?;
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
    dormant: bool,
) -> Result<(), SnapshotError<H::Error, W::Error>>
where
    H: Host,
    W: Writer,
{
    let kind = if dormant { "kind" } else { "reaction_kind" };
    let (fulfilled, rejected, capability) = match reactions {
        Reactions::Dispose(disposal) => {
            out.named_u8(kind, DISPOSAL)?;
            return out.named_u32("result_promise_id", disposal.output().index());
        }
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
    out.named_u8(kind, u8::from(fulfilled.is_some()))?;
    if let Some(id) = fulfilled {
        out.named_u32("fulfilled_id", id.index())?;
    }
    out.named_flag("has_rejected", rejected.is_some())?;
    if let Some(id) = rejected {
        out.named_u32("rejected_id", id.index())?;
    }
    out.named_flag("has_capability", capability.is_some())?;
    if let Some(callbacks) = capability {
        out.named_u32("resolve_id", callbacks.resolve.index())?;
        out.named_u32("reject_id", callbacks.reject.index())?;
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
    let id = ObjectId::new(input.named_u32("promise_id")?);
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
            let tag = if input.legacy_disposal() {
                u8::from(input.named_flag("has_fulfilled")?)
            } else {
                input.named_u8("reaction_kind")?
            };
            let reactions = read_reactions(input, heap, id, tag)?;
            let target = reactions.selected(result).realm_target(id);
            let mut context = context;
            if let RealmTarget::Direct(callback) = target
                && input.legacy_realms()
            {
                // Before v30, forwarding captured the source promise's realm.
                // Check the old link before switching to the selected callback.
                check_capture(input, heap, realm, RealmTarget::Direct(id))?;
                context.realm = heap.realm_of(callback)?;
            }
            check_capture(input, heap, context.realm, target)?;
            return jobs.reaction(&mut promise, reactions, Some(context));
        }
        Ready::Thenable => {
            let thenable = ObjectId::new(input.named_u32("thenable_id")?);
            heap.check_value(Value::Object(thenable))
                .map_err(SnapshotError::link)?;
            let function = read_callable(input, heap, "then_id")?;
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
            let referrer = input.named_u32("referrer")?;
            let specifier = StringId::new(input.named_u32("specifier")?);
            heap.string(specifier).map_err(SnapshotError::link)?;
            let mut name = jillclimb_value::ModuleName::source(specifier);
            if typed {
                let value = StringId::new(input.named_u32("module_type")?);
                heap.string(value).map_err(SnapshotError::link)?;
                name.module_type = Some(value);
            }
            jobs.import(&mut promise, referrer, name)?;
        }
        Ready::Imported => {
            let result = if input.named_flag("resolved")? {
                Ok(read_namespace(input, heap)?)
            } else {
                let reason = input.named_value("rejection")?;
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
    let id = ObjectId::new(input.named_u32("result_promise_id")?);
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
    let id = ObjectId::new(input.named_u32("namespace_id")?);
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
    tag: u8,
) -> Result<Reactions, SnapshotError<H::Error, R::Error>>
where
    H: HeapHost,
    R: Reader,
{
    let fulfilled = match tag {
        0 => None,
        1 => Some(ObjectId::new(input.named_u32("fulfilled_id")?)),
        DISPOSAL if !input.legacy_disposal() => {
            let output = ObjectId::new(input.named_u32("result_promise_id")?);
            let ObjectKind::Promise(mut promise) =
                heap.kind(output).map_err(SnapshotError::link)?
            else {
                return Err(SnapshotError::Invalid);
            };
            let reaction = promise
                .link_disposal(source)
                .ok_or(SnapshotError::Invalid)?;
            heap.set_kind(output, ObjectKind::Promise(promise))?;
            return Ok(reaction);
        }
        _ => return Err(SnapshotError::Invalid),
    };
    let rejected = if input.named_flag("has_rejected")? {
        Some(ObjectId::new(input.named_u32("rejected_id")?))
    } else {
        None
    };
    if !input.named_flag("has_capability")? {
        return Handlers::link(heap, source, fulfilled, rejected).map_err(SnapshotError::link);
    }
    let capability = Callbacks {
        resolve: read_callable(input, heap, "resolve_id")?,
        reject: read_callable(input, heap, "reject_id")?,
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
    name: &'static str,
) -> Result<ObjectId, SnapshotError<H::Error, R::Error>>
where
    H: HeapHost,
    R: Reader,
{
    let id = ObjectId::new(input.named_u32(name)?);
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
