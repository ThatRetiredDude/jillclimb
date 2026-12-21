//! Promise records span heap slots and per-realm job storage. The header
//! preserves capacity for reproducible growth and accounting. Ordered
//! records contain only guest handles. Private links are rebuilt locally.
#![no_std]

use jillclimb_heap::{
    AsyncGenerator, AwaitHandlers, Heap, HeapHost, JobLinks, JobRealms, ObjectKind,
};
use jillclimb_jobs::{
    Callbacks, Capture, Dormant, Function, Job, JobContext, JobHost, Jobs, OwnedJobs, Promise,
    Reactions, RealmTarget, Restore, SavedRealm, Settlement,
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
    pending_reject: Option<ObjectId>,
}

impl Chains {
    fn visit<H, R>(
        &mut self,
        input: &mut Decoder<'_, H, R>,
        heap: &Heap<H>,
        primary: Element,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        H: HeapHost,
        R: Reader,
    {
        self.found = self.found.checked_add(1).ok_or(SnapshotError::Invalid)?;
        // Every allSettled batch issues its own reject handler before
        // the next batch can issue a primary. Property slots may intervene.
        if self.pending_reject.is_some() {
            return Err(SnapshotError::Invalid);
        }
        let head = primary.first();
        let group = match primary.group() {
            Some(group) => group,
            None => element(heap, head)?.group().ok_or(SnapshotError::Invalid)?,
        };
        if group.kind() == Kind::AllSettled {
            self.pending_reject = Some(primary.id());
        }
        if primary.id() != head {
            return Ok(());
        }
        require_callable(heap, group.callback())?;
        let mut id = group.last();
        loop {
            input.check()?;
            self.linked = self.linked.checked_add(1).ok_or(SnapshotError::Invalid)?;
            let item = element(heap, id)?;
            if item.first() != head
                || matches!(
                    (group.kind(), item.result()),
                    (Kind::All, Some(Err(_))) | (Kind::Any, Some(Ok(_)))
                )
            {
                return Err(SnapshotError::Invalid);
            }
            let Some(previous) = item.previous() else {
                return Ok(());
            };
            id = previous;
        }
    }

    fn pair<H, E>(&mut self, primary: ObjectId) -> Result<(), SnapshotError<H, E>> {
        if self.pending_reject.take() != Some(primary) {
            return Err(SnapshotError::Invalid);
        }
        Ok(())
    }
}

enum Ready {
    Reaction(SavedRealm),
    Thenable(SavedRealm),
    Import { typed: bool },
    Imported,
    ImportReaction(JobContext),
}

impl Ready {
    /// An unprefixed job was issued in the primary realm.
    fn read<H, R>(
        input: &mut Decoder<'_, H, R>,
        heap: &Heap<H>,
        resolve: &impl Fn(CodeId) -> Result<Option<ScriptOrModule>, Fault<H::Error>>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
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
        let context = JobContext { realm, source };
        match (tag, realm, source) {
            (0, _, _) => Ok(Self::Reaction(SavedRealm::new(context))),
            (1, _, _) => Ok(Self::Thenable(SavedRealm::new(context))),
            (2, RealmId::PRIMARY, None) => Ok(Self::Import { typed: false }),
            (5, RealmId::PRIMARY, None) => Ok(Self::Import { typed: true }),
            (3, RealmId::PRIMARY, None) => Ok(Self::Imported),
            (4, RealmId::PRIMARY, _) => Ok(Self::ImportReaction(context)),
            _ => Err(SnapshotError::Invalid),
        }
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
            Job::Reaction {
                promise, reactions, ..
            } => {
                out.named_u8(kind, 0)?;
                out.named_u32("promise_id", promise.index())?;
                return write_reactions(out, reactions, false);
            }
            Job::Thenable {
                resolver,
                thenable,
                then,
                ..
            } => (
                1,
                [
                    ("promise_id", resolver.promise().index()),
                    ("thenable_id", thenable.index()),
                    ("then_id", then.function.index()),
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
            Job::ImportReaction { reaction, .. } => (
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
    if jobs.needs_source() || heap.check_jobs(jobs, out.budget()).is_err() {
        return Err(SnapshotError::Invalid);
    }
    out.begin("jobs")?;
    out.named_size("capacity", jobs.capacity())?;
    let mut ready = jobs.ready_jobs();
    out.named_u32("ready_count", ready.count())?;
    while let Some(queued) = ready.read()? {
        out.begin("job")?;
        let mut kind = "kind";
        if queued.realm() != RealmId::PRIMARY {
            out.named_u8(kind, REALM_PREFIX)?;
            out.named_u32("realm_id", queued.realm().index())?;
            kind = "prefixed_kind";
        }
        if let Some(source) = queued.context().source {
            out.named_u8(kind, SOURCE_PREFIX)?;
            out.named_u32("source_id", source.code().0)?;
            kind = "sourced_kind";
        }
        Ready::write(out, kind, queued)?;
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
        let mut dormant = promise.dormant(jobs);
        let count = dormant.count()?;
        if count == 0 {
            continue;
        }
        out.begin("queue")?;
        out.named_u32("reaction_count", count)?;
        while let Some(job) = dormant.read_snapshot()? {
            out.begin("reaction")?;
            match job {
                Dormant::Reaction { reactions, .. } => {
                    write_reactions(out, reactions, true)?;
                }
                Dormant::ImportReaction(reaction) => {
                    // Ordinary dormant records begin with a 0/1 handler flag.
                    out.named_u8("kind", 4)?;
                    out.named_u32("result_promise_id", reaction.promise.index())?;
                    out.named_u32("namespace_id", reaction.namespace.index())?;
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
) -> Result<OwnedJobs<H>, SnapshotError<H::Error, R::Error>>
where
    H: HeapHost + JobHost,
    R: Reader,
{
    let Links {
        valid_bigint,
        resolve,
    } = links;
    Jobs::read_snapshot(host, budget, input, timers, |input, ready, jobs| {
        let mut links = heap.restore_jobs(jobs).map_err(SnapshotError::link)?;
        let heap = &mut links;
        if ready != 0 {
            let mut realms = heap.index_job_realms(input)?;
            for _ in 0..ready {
                input.begin("job")?;
                read_ready(input, &mut realms, jobs, &valid_bigint, &resolve)?;
                input.end()?;
            }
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
                if promise.id() != id {
                    return Err(SnapshotError::Invalid);
                }
                read_dormant(input, heap, jobs, &mut promise)?;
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
                    Function::RejectElement(primary) => chains.pair(primary)?,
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
        if chains.found != chains.linked || chains.pending_reject.is_some() {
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
    heap: &mut JobLinks<'_, H>,
    jobs: &mut Restore<'_, H>,
    promise: &mut Promise,
) -> Result<(), SnapshotError<H::Error, R::Error>>
where
    H: HeapHost + JobHost,
    R: Reader,
{
    let id = promise.id();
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
                    let reactions = read_reactions(input, heap, jobs, id, tag)?;
                    jobs.dormant_reaction(promise, reactions)?;
                }
                4 if heap.realm_of(id)? == RealmId::PRIMARY => {
                    read_import_reaction(input, heap, jobs, promise, None)?
                }
                _ => return Err(SnapshotError::Invalid),
            }
            input.end()?;
        }
        input.end()?;
    } else if !reserved {
        return Ok(());
    }
    heap.update_promise(jobs, *promise)?;
    Ok(())
}

fn read_requests<H, R>(
    input: &mut Decoder<'_, H, R>,
    heap: &mut JobLinks<'_, H>,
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
    let requests = jobs.read_requests(input, id, |value, request| {
        let callbacks = request.callbacks();
        let result = heap.reserve_request_result(request)?;
        if previous.index() >= result.index() || !jillclimb_heap::predates(value, result) {
            return Err(Fault::InvalidState);
        }
        previous = callbacks.reject;
        check_value(heap, value, valid_bigint)
    })?;
    heap.restore_requests(requests, state)?;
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
    heap: &mut JobRealms<'_, H>,
    jobs: &mut Restore<'_, H>,
    valid_bigint: &impl Fn(BigIntId) -> bool,
    resolve: &impl Fn(CodeId) -> Result<Option<ScriptOrModule>, Fault<H::Error>>,
) -> Result<(), SnapshotError<H::Error, R::Error>>
where
    H: HeapHost + JobHost,
    R: Reader,
{
    let tag = Ready::read(input, heap, resolve)?;
    let id = ObjectId::new(input.named_u32("promise_id")?);
    let mut promise = source(heap, id)?;
    if matches!(
        tag,
        Ready::Import { .. } | Ready::Imported | Ready::ImportReaction(_)
    ) && heap.realm_of(id)? != RealmId::PRIMARY
    {
        return Err(SnapshotError::Invalid);
    }
    match tag {
        Ready::Reaction(realm) => {
            let result = promise.result().ok_or(SnapshotError::Invalid)?;
            let tag = if input.legacy_disposal() {
                u8::from(input.named_flag("has_fulfilled")?)
            } else {
                input.named_u8("reaction_kind")?
            };
            let reactions = read_reactions(input, &mut heap.links(), jobs, id, tag)?;
            // Before v30, forwarding retained the source promise's realm.
            let realm = if input.legacy_realms()
                && let RealmTarget::Direct(callback) = reactions.selected(result).realm_target(id)
            {
                realm
                    .forwarded(heap.realm_of(id)?, heap.realm_of(callback)?)
                    .ok_or(SnapshotError::Invalid)?
            } else {
                realm
            };
            return jobs.reaction(&mut promise, reactions, realm, |target| {
                lookup_realm(input.traversal(), heap, target)
            });
        }
        Ready::Thenable(realm) => {
            let thenable = ObjectId::new(input.named_u32("thenable_id")?);
            heap.check_value(Value::Object(thenable))
                .map_err(SnapshotError::link)?;
            let function = read_callable(input, heap, "then_id")?;
            jobs.thenable(&mut promise, thenable, function, realm, |target| {
                lookup_realm(input.traversal(), heap, target)
            })?;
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
        Ready::ImportReaction(context) => {
            return read_import_reaction(
                input,
                &mut heap.links(),
                jobs,
                &mut promise,
                Some(context),
            );
        }
    }
    heap.links().update_promise(jobs, promise)?;
    Ok(())
}

fn read_import_reaction<H, R>(
    input: &mut Decoder<'_, H, R>,
    heap: &mut JobLinks<'_, H>,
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
    heap.update_promise(jobs, promise)?;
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

fn lookup_realm<H>(
    mut scan: jillclimb_snapshot::Traversal<'_, H>,
    heap: &JobRealms<'_, H>,
    target: RealmTarget,
) -> Result<Option<RealmId>, Fault<H::Error>>
where
    H: HeapHost,
{
    let mut check = || scan.check().map_err(jillclimb_policy::Stop::fault);
    if let RealmTarget::Handler { function, .. } = target
        && !matches!(
            heap.object_at(function.index())?,
            Some(ObjectKind::Await { .. })
        )
    {
        check()?;
        heap.indexed_job_realm(function)
    } else {
        jillclimb_function_realm::job(heap, target, check)
    }
}

fn read_reactions<H, R>(
    input: &mut Decoder<'_, H, R>,
    heap: &mut JobLinks<'_, H>,
    jobs: &Restore<'_, H>,
    source_id: ObjectId,
    tag: u8,
) -> Result<Reactions, SnapshotError<H::Error, R::Error>>
where
    H: HeapHost + JobHost,
    R: Reader,
{
    let fulfilled = match tag {
        0 => None,
        1 => Some(ObjectId::new(input.named_u32("fulfilled_id")?)),
        DISPOSAL if !input.legacy_disposal() => {
            let output = ObjectId::new(input.named_u32("result_promise_id")?);
            let mut promise = source(heap, output)?;
            let reaction = promise
                .link_disposal(source_id)
                .ok_or(SnapshotError::Invalid)?;
            heap.update_promise(jobs, promise)?;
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
        let (Some(owner), Some(reject)) = (fulfilled, rejected) else {
            return Err(SnapshotError::link(Fault::InvalidState));
        };
        return AwaitHandlers::link(heap, source_id, owner, reject).map_err(SnapshotError::link);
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
    if promise.id() != id {
        return Err(SnapshotError::Invalid);
    }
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
