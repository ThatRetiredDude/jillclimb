//! Realm-local scheduling of cyclic module records. Retain resolved guest
//! links, never registry keys or authority to ask a loader for new code.
#![no_std]

use core::future::Future;
use core::num::NonZeroUsize;
use core::pin::pin;

use jillclimb_bytecode::{Constant, ModuleEntry, ModuleEntryId, TopLevel};
use jillclimb_environment::{EnvironmentAccess, Environments};
use jillclimb_gc::{Gc, Result as GcResult, Space};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_heap_storage::{Metered, copy_funded};
use jillclimb_import_permission::{ImportAttributes, ImportGrant};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_jobs::{Import, Job, JobHost, Jobs, Promise, Settlement};
use jillclimb_module_graph::{
    CheckedLoad, DependencyEdges, DynamicRequest, Evaluation, FreshRoot, GrantedRoot, ImportSite,
    LinkError, LinkFailure, Lookup, ModuleLoader, ModuleStores, module_specifier,
};
use jillclimb_modules::Instance;
use jillclimb_policy::{Budget, Capability, Fault, Host, Reservation, Resource, live};
use jillclimb_programs::{CodeId, Load, ProgramHost, ProgramTrace, Programs};
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError, Writer};
use jillclimb_value::{ObjectId, RealmId, Value};

/// Storage for links and evaluation state that may outlive the loader.
pub trait ModuleStateHost: Host {
    type ModuleStateBuffer: AsRef<[ModuleStateSlot]> + AsMut<[ModuleStateSlot]> + Send + Sync;

    fn module_state_buffer(
        &self,
        slots: usize,
    ) -> impl Future<Output = Result<Self::ModuleStateBuffer, Self::Error>> + Send;
}

/// Permission to drain jobs without advancing module evaluations.
#[derive(Clone, Copy)]
pub struct NestedJobs<'a>(core::marker::PhantomData<&'a ()>);

/// Records stay in code ID order for lookup. Evaluation has its own
/// postorder because a later import can enter an unvisited cycle elsewhere.
pub struct Modules<H: ModuleStateHost> {
    slots: Metered<H::ModuleStateBuffer>,
    stores: Option<ModuleStores>,
    len: usize,
    visited: usize,
    active: usize,
}

impl<H: ModuleStateHost> Modules<H> {
    pub const fn new() -> Self {
        Self {
            slots: Metered::empty(),
            stores: None,
            len: 0,
            visited: 0,
            active: 0,
        }
    }

    /// A nested drain cannot settle async dependencies between jobs.
    /// Borrow this state until the drain ends so no evaluation can start.
    pub const fn nested_jobs(&self) -> Option<NestedJobs<'_>> {
        if self.active == 0 {
            Some(NestedJobs(core::marker::PhantomData))
        } else {
            None
        }
    }

    /// Keep the scheduler and its source registry together through relocation.
    pub fn gc_roots<'a>(
        &'a mut self,
        programs: &'a mut Programs<H>,
        gc: &mut Gc<'_>,
        budget: &mut Budget,
    ) -> GcResult<ModuleTrace<'a, H>>
    where
        H: ProgramHost,
    {
        gc.check_bind(Space::Program, programs.gc_len()?)?;
        self.slots.check_payer(budget)?;
        if let Some(stores) = self.stores
            && programs.registry(budget).map_err(|_| Fault::InvalidState)? != stores.registry()
        {
            return Err(Fault::InvalidState);
        }
        // Authenticate the ordering used by binary search on the same host
        // slice we will rewrite. Mark copies until the plan is complete.
        let rows = self
            .slots
            .write_funded(gc.cancellation(), budget)?
            .get_mut(..self.len)
            .ok_or(Fault::Capacity)?;
        let mut previous = None;
        for slot in rows.iter() {
            let mut record = slot.record;
            let key = record.key().ok_or(Fault::InvalidState)?;
            if previous.is_some_and(|prior| prior >= key) {
                return Err(Fault::InvalidState);
            }
            previous = Some(key);
            record.gc(gc)?;
        }
        Ok(ModuleTrace {
            rows,
            programs: programs.gc_roots(gc)?,
        })
    }

    /// Keep edges for dynamic imports, shared instances and async dependencies.
    /// Changed resolutions cannot silently replace an existing live cell.
    pub async fn register(
        &mut self,
        host: &H,
        budget: &mut Budget,
        programs: &Programs<H>,
        evaluation: &Evaluation<'_>,
    ) -> Result<(), Fault<H::Error>>
    where
        H: ProgramHost,
    {
        let stores = evaluation.stores(budget)?;
        if programs.registry(budget)? != stores.registry()
            || self.stores.is_some_and(|prior| prior != stores)
        {
            return Err(Fault::InvalidState);
        }
        self.slots.check_payer(budget)?;
        if evaluation.linked().is_none() {
            // A cached leaf still resolves a namespace and possibly a promise.
            self.stores = Some(stores);
            return Ok(());
        }
        let initial = self.len == 0;
        // Empty snapshots carry no allocation. Stage the first buffer and
        // its charge together. Established graphs retain metered capacity
        // on cancellation, but never expose a partial header or edge list.
        let mut fresh = Metered::empty();
        {
            let mut registration = Registration::<H> {
                slots: if initial { &mut fresh } else { &mut self.slots },
                memory: budget.reserve(host, live::MemoryBytes, 0)?,
                len: self.len,
                initial,
            };
            pin!(registration.link(host, programs, evaluation)).await?;
            self.len = registration.len;
            self.stores = Some(stores);
            registration.memory.keep();
        }
        if initial {
            self.slots = fresh;
        }
        Ok(())
    }

    fn stores(&self, budget: &Budget) -> Result<ModuleStores, Fault<H::Error>> {
        self.slots.check_payer(budget)?;
        self.stores.ok_or(Fault::InvalidState)
    }

    fn records(&self) -> Result<&[ModuleStateSlot], Fault<H::Error>> {
        self.slots.read()?.get(..self.len).ok_or(Fault::Capacity)
    }

    /// Search by code and request row. Reauthorizing every import must
    /// not rescan all earlier edges on each request. The module header
    /// sorts before its edges, which are recorded in source order.
    fn lookup<P>(
        rows: &[ModuleStateSlot],
        code: CodeId,
        row: Option<u32>,
        mut step: impl FnMut() -> Result<(), P>,
    ) -> Result<Position, P>
    where
        P: From<Fault<H::Error>>,
    {
        let (mut low, mut high) = (0, rows.len());
        while low < high {
            step()?;
            let middle = usize::midpoint(low, high);
            let record = rows.get(middle).ok_or(Fault::InvalidState)?.record;
            let found = record.key().ok_or(Fault::InvalidState)?;
            match found.cmp(&(code.0, row)) {
                core::cmp::Ordering::Less => low = middle.checked_add(1).ok_or(Fault::Overflow)?,
                core::cmp::Ordering::Greater => high = middle,
                core::cmp::Ordering::Equal => return Ok(Position::Found(middle, record)),
            }
        }
        Ok(if low == rows.len() {
            Position::End
        } else {
            Position::Gap
        })
    }

    fn find<P>(
        &self,
        code: CodeId,
        step: impl FnMut() -> Result<(), P>,
    ) -> Result<Option<(usize, Node)>, P>
    where
        P: From<Fault<H::Error>>,
    {
        match Self::lookup(self.records()?, code, None, step)? {
            Position::Found(index, Record::Module(node)) => Ok(Some((index, node))),
            Position::Found(..) => Err(Fault::InvalidState.into()),
            Position::Gap | Position::End => Ok(None),
        }
    }

    /// Code numbers are local to one program registry. Keep its checked
    /// edge slice through both the static match and dynamic reauthorization.
    pub fn retained_edges<'a>(
        &'a self,
        programs: &'a Programs<H>,
        budget: &Budget,
    ) -> Result<RetainedEdges<'a, H>, Fault<H::Error>>
    where
        H: ProgramHost,
    {
        self.slots.check_payer(budget)?;
        // The graph can be empty at the first import. The retained source
        // already has a registry and a live payer even then.
        let registry = programs.registry(budget)?;
        if self
            .stores
            .is_some_and(|prior| registry != prior.registry())
        {
            return Err(Fault::InvalidState);
        }
        Ok(RetainedEdges {
            owner: self,
            programs,
            rows: self.records()?,
        })
    }

    fn edges(&self, index: usize) -> Result<&[ModuleStateSlot], Fault<H::Error>> {
        self.records()?
            .get(index.checked_add(1).ok_or(Fault::Overflow)?..)
            .ok_or(Fault::InvalidState)
    }

    /// Import reactions follow the cycle root's evaluation promise.
    pub fn cycle<P>(&self, code: CodeId, work: impl FnMut() -> Result<(), P>) -> Result<CodeId, P>
    where
        P: From<Fault<H::Error>>,
    {
        Ok(self.find(code, work)?.map_or(code, |(_, node)| node.cycle))
    }

    pub fn contains<P>(&self, code: CodeId, work: impl FnMut() -> Result<(), P>) -> Result<bool, P>
    where
        P: From<Fault<H::Error>>,
    {
        Ok(self.find(code, work)?.is_some())
    }

    /// `InnerModuleEvaluation` visits a dependency's own error first.
    /// `Evaluate`, including a dynamic import, uses the cycle root's
    /// top-level capability. Neither path revisits its dependencies.
    pub fn prior(
        &self,
        host: &H,
        budget: &mut Budget,
        code: CodeId,
        heap: &Heap<H>,
        env: &Environments<H>,
        dependency: bool,
    ) -> Result<Prior, Fault<H::Error>>
    where
        H: HeapHost + EnvironmentAccess<EnvironmentError = <H as Host>::Error>,
    {
        self.stores(budget)?.check(budget, heap, env)?;
        let mut step = || budget.charge(host, Resource::Fuel, 1);
        let Some((_, mut node)) = self.find(code, &mut step)? else {
            return Ok(Prior::Return(env.module_evaluation(code.0, &mut step)?));
        };
        if node.cycle != code {
            let root = self
                .find(node.cycle, &mut step)?
                .ok_or(Fault::InvalidState)?
                .1;
            // A synchronous abrupt exit marks every member on the open
            // evaluation stack. Even a body that later resumes and throws
            // cannot replace this error. Async rejections, in contrast,
            // belong to the individual member on a static request.
            if let Stage::Failed(reason) = root.stage {
                return Ok(Prior::Throw(reason));
            }
            if dependency && let Some(reason) = node.error(heap, env, &mut step)? {
                return Ok(Prior::Throw(reason));
            }
            node = root;
        }
        if let Stage::Failed(reason) = node.stage {
            return Ok(Prior::Throw(reason));
        }
        let id = env.module_evaluation(node.code.0, &mut step)?;
        if dependency
            && matches!(node.stage, Stage::Done)
            && let Some(id) = id
            && let Some(Settlement::Rejected(reason)) = promise(heap, id)?.result()
        {
            return Ok(Prior::Throw(reason));
        }
        Ok(Prior::Return(id))
    }

    /// Install the cycle and postorder from the walk that actually
    /// reaches this module. Linking alone never commits either one.
    pub fn begin(
        &mut self,
        host: &H,
        budget: &mut Budget,
        code: CodeId,
        cycle: CodeId,
        dependency: bool,
    ) -> Result<Option<Visit<'_, H>>, Fault<H::Error>> {
        self.slots.check_payer(budget)?;
        let (_, mut node) = self
            .find(code, || budget.charge(host, Resource::Fuel, 1))?
            .ok_or(Fault::InvalidState)?;
        if matches!(node.stage, Stage::Linked) {
            node.cycle = cycle;
            if !dependency {
                node.role = Role::Entry;
            }
            node.order = Some(self.order(node)?);
            return Ok(Some(Visit {
                modules: self,
                node: node.with_stage(()),
            }));
        }
        Ok(None)
    }

    fn order(&self, node: Node) -> Result<NonZeroUsize, Fault<H::Error>> {
        let order = NonZeroUsize::MIN
            .checked_add(self.visited)
            .ok_or(Fault::Overflow)?;
        if node.order.is_some() || order.get() > self.len {
            return Err(Fault::InvalidState);
        }
        Ok(order)
    }

    /// Acquire both writable fields before publishing the paired completion.
    /// The reverse index may occupy the same slot as the module.
    fn visit(
        &mut self,
        host: &H,
        budget: &mut Budget,
        index: usize,
        node: Node,
        publish: impl FnOnce(&mut Budget) -> Result<(), Fault<H::Error>>,
    ) -> Result<(), Fault<H::Error>> {
        let order = node.order.ok_or(Fault::InvalidState)?;
        let slots = self.slots.write_funded(host, budget)?;
        let (record, visited_at) = if index == self.visited {
            let slot = slots.get_mut(index).ok_or(Fault::Capacity)?;
            (&mut slot.record, &mut slot.visited_at)
        } else {
            let [slot, row] = slots
                .get_disjoint_mut([index, self.visited])
                .map_err(|_| Fault::Capacity)?;
            (&mut slot.record, &mut row.visited_at)
        };
        // Resolve the same unvisited header in the final host view
        // before publishing an irreversible program completion.
        if !matches!(record, Record::Module(live) if live.code == node.code && live.order.is_none())
        {
            return Err(Fault::InvalidState);
        }
        publish(budget)?;
        *record = Record::Module(node);
        *visited_at = index;
        self.visited = order.get();
        Ok(())
    }

    fn visit_index(&self, position: usize) -> Result<usize, Fault<H::Error>> {
        Ok(self
            .records()?
            .get(position)
            .ok_or(Fault::InvalidState)?
            .visited_at)
    }

    fn visited(&self, position: usize) -> Result<Node, Fault<H::Error>> {
        let at = self.visit_index(position)?;
        let rows = self.records()?;
        let Record::Module(node) = rows.get(at).ok_or(Fault::InvalidState)?.record else {
            return Err(Fault::InvalidState);
        };
        Ok(node)
    }

    fn update(
        &mut self,
        host: &H,
        budget: &mut Budget,
        expected: Node<Body>,
        stage: Stage,
    ) -> Result<(), Fault<H::Error>> {
        let publish = self.prepare_update(host, budget, expected, stage)?;
        budget.check(host)?;
        publish();
        Ok(())
    }

    /// Reserve the checked row and count together. Only this module can
    /// publish the transition after the promise's final cancellation check.
    fn prepare_update<'slots>(
        &'slots mut self,
        host: &H,
        budget: &mut Budget,
        expected: Node<Body>,
        stage: Stage,
    ) -> Result<impl FnOnce() + use<'slots, H>, Fault<H::Error>> {
        self.slots.check_payer(budget)?;
        let (index, _) = self
            .find(expected.code, || budget.charge(host, Resource::Fuel, 1))?
            .ok_or(Fault::InvalidState)?;
        let active = self
            .active
            .checked_sub(1)
            .and_then(|n| n.checked_add(usize::from(stage.pending())))
            .ok_or(Fault::InvalidState)?;
        let slot = self
            .slots
            .write_funded(host, budget)?
            .get_mut(index)
            .ok_or(Fault::Capacity)?;
        let Record::Module(live) = &mut slot.record else {
            return Err(Fault::InvalidState);
        };
        // The active count and handling decision belong to the pending
        // module originally lent to the VM, including its role and cycle.
        if live.active() != Some(expected) {
            return Err(Fault::InvalidState);
        }
        let count = &mut self.active;
        Ok(move || {
            live.stage = stage;
            *count = active;
        })
    }

    /// The FIFO reaction that completes a child also releases newly ready
    /// ancestors. Scan in evaluation order without scheduling extra ticks.
    pub fn scan(&mut self) -> Scan<'_, H> {
        Scan {
            modules: self,
            index: 0,
            rejections: Rejections::default(),
        }
    }

    fn child(
        &self,
        parent: Node,
        target: CodeId,
        mut step: impl FnMut() -> Result<(), Fault<H::Error>>,
    ) -> Result<Option<(usize, Node)>, Fault<H::Error>> {
        let (mut at, mut child) = self.find(target, &mut step)?.ok_or(Fault::InvalidState)?;
        // During the first walk, a request for a body with no
        // postorder yet is an edge back to an open DFS ancestor.
        if child.order.is_none() && matches!(parent.stage, Stage::Linked) {
            return Ok(None);
        }
        if child.cycle == parent.cycle {
            // A back edge to an evaluating ancestor never waits for it.
            if child.order >= parent.order {
                return Ok(None);
            }
        } else if child.cycle != child.code {
            (at, child) = self
                .find(child.cycle, &mut step)?
                .ok_or(Fault::InvalidState)?;
        }
        Ok(Some((at, child)))
    }

    fn dependencies(
        &self,
        host: &H,
        budget: &mut Budget,
        parent: Node,
        heap: &Heap<H>,
        env: &Environments<H>,
    ) -> Result<Readiness, Fault<H::Error>>
    where
        H: HeapHost + EnvironmentAccess<EnvironmentError = <H as Host>::Error>,
    {
        let mut step = || budget.charge(host, Resource::Fuel, 1);
        let code = parent.code;
        let (index, _) = self.find(code, &mut step)?.ok_or(Fault::InvalidState)?;
        let mut result = Readiness::Ready;
        for entry in self.edges(index)? {
            step()?;
            let Record::Edge { target, .. } = entry.record else {
                break;
            };
            let Some((_, child)) = self.child(parent, target, &mut step)? else {
                continue;
            };
            match child.stage {
                Stage::Waiting(_) | Stage::Running(_) => result = Readiness::Waiting,
                Stage::Done | Stage::Failed(_) => {
                    if let Some(reason) = child.error(heap, env, &mut step)? {
                        return Ok(Readiness::Rejected(reason));
                    }
                }
                Stage::Linked => return Err(Fault::InvalidState),
            }
        }
        // GatherAvailableAncestors excludes a failed cycle when a body
        // becomes ready. Its own dependencies can still reject with a
        // different reason. The root follows its members in this scan.
        if matches!(result, Readiness::Ready) && parent.cycle != code {
            let (_, root) = self
                .find(parent.cycle, &mut step)?
                .ok_or(Fault::InvalidState)?;
            if let Some(reason) = root.error(heap, env, &mut step)? {
                return Ok(Readiness::Rejected(reason));
            }
        }
        Ok(result)
    }

    /// Build reverse links only on the first rejection of a turn. Linking
    /// backwards preserves registration order in each child's list. The
    /// source-order edges and postorder stay intact for reuse and snapshots.
    async fn index_parents(
        &mut self,
        host: &H,
        budget: &mut Budget,
    ) -> Result<(), Fault<H::Error>> {
        for position in 0..self.visited {
            budget.charge_fuel(host, 1).await?;
            let at = self.visit_index(position)?;
            if let Some(parents) = self.parents(at)? {
                parents.0 = None;
            }
        }
        for position in (0..self.visited).rev() {
            budget.charge_fuel(host, 1).await?;
            let parent = self.visited(position)?;
            if !matches!(parent.stage, Stage::Waiting(_)) {
                continue;
            }
            let mut edge = self.visit_index(position)?;
            loop {
                edge = edge.checked_add(1).ok_or(Fault::Overflow)?;
                let Some(Record::Edge { target, .. }) =
                    self.records()?.get(edge).map(|slot| slot.record)
                else {
                    break;
                };
                budget.charge_fuel(host, 1).await?;
                let Some((at, _)) =
                    self.child(parent, target, || budget.charge(host, Resource::Fuel, 1))?
                else {
                    continue;
                };
                if let Some(parents) = self.parents(at)? {
                    let link = ParentEdge(NonZeroUsize::new(edge).ok_or(Fault::InvalidState)?);
                    let next = parents.0.replace(link);
                    *self.parent_link(link)?.1 = ParentLink::Next(next);
                }
            }
        }
        Ok(())
    }

    fn record_mut(&mut self, at: usize) -> Result<&mut Record, Fault<H::Error>> {
        Ok(&mut self
            .slots
            .write()?
            .get_mut(at)
            .ok_or(Fault::Capacity)?
            .record)
    }

    fn parents(&mut self, at: usize) -> Result<Option<&mut Parents>, Fault<H::Error>> {
        let Record::Module(node) = self.record_mut(at)? else {
            return Err(Fault::InvalidState);
        };
        Ok(match &mut node.stage {
            Stage::Waiting(parents) | Stage::Running(parents) => Some(parents),
            Stage::Linked | Stage::Done | Stage::Failed(_) => None,
        })
    }

    fn parent_link(
        &mut self,
        edge: ParentEdge,
    ) -> Result<(CodeId, &mut ParentLink), Fault<H::Error>> {
        let Record::Edge {
            code, parent_link, ..
        } = self.record_mut(edge.0.get())?
        else {
            return Err(Fault::InvalidState);
        };
        Ok((*code, parent_link))
    }

    /// `AsyncModuleExecutionRejected` settles parents in depth-first
    /// postorder. Consume each edge once and reuse it as our return link.
    async fn next_rejected_parent(
        &mut self,
        host: &H,
        budget: &mut Budget,
        walk: &mut Rejections,
    ) -> Result<Option<CodeId>, Fault<H::Error>> {
        if !walk.indexed {
            pin!(self.index_parents(host, budget)).await?;
            walk.indexed = true;
        }
        loop {
            budget.charge_fuel(host, 1).await?;
            let code = walk.current.ok_or(Fault::InvalidState)?;
            let (at, _) = self
                .find(code, || budget.charge(host, Resource::Fuel, 1))?
                .ok_or(Fault::InvalidState)?;
            let head = self.parents(at)?.ok_or(Fault::InvalidState)?.0;
            if let Some(edge) = head {
                let (parent, link) = self.parent_link(edge)?;
                let ParentLink::Next(next) = *link else {
                    return Err(Fault::InvalidState);
                };
                *link = ParentLink::Back(code, walk.back);
                self.parents(at)?.ok_or(Fault::InvalidState)?.0 = next;
                walk.back = Some(edge);
                walk.current = Some(parent);
            } else if let Some(edge) = walk.back {
                let (_, link) = self.parent_link(edge)?;
                let ParentLink::Back(child, back) = *link else {
                    return Err(Fault::InvalidState);
                };
                walk.current = Some(child);
                walk.back = back;
                return Ok(Some(code));
            } else {
                walk.current = None;
                return Ok(None);
            }
        }
    }

    /// Write the same ordered links and capacity so future growth and
    /// guest fuel costs stay identical on both sides of a checkpoint.
    pub fn write_snapshot<W>(
        &self,
        out: &mut Encoder<'_, H, W>,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        W: Writer,
    {
        self.slots.check_payer(out.budget())?;
        out.begin("modules")?;
        out.named_size("count", self.len)?;
        if self.len == 0 {
            return out.end();
        }
        out.named_size("capacity", self.slots.capacity())?;
        for slot in self.records()? {
            out.begin("module_record")?;
            match slot.record {
                Record::Empty => return Err(SnapshotError::Invalid),
                Record::Edge { row, target, .. } => {
                    out.named_u8("kind", 5)?;
                    out.named_u32("row", row)?;
                    out.named_u32("target", target.0)?;
                }
                Record::Module(node) => {
                    let tag = match node.stage {
                        Stage::Linked => 0,
                        Stage::Waiting(_) => 1,
                        Stage::Running(_) => 2,
                        Stage::Done => 3,
                        Stage::Failed(_) => 4,
                    };
                    out.named_u8(
                        "kind",
                        if node.role == Role::Dependency {
                            tag | 8
                        } else {
                            tag
                        },
                    )?;
                    out.named_u32("code", node.code.0)?;
                    out.named_u32("cycle", node.cycle.0)?;
                    if let Stage::Failed(reason) = node.stage {
                        out.named_value("reason", reason)?;
                    }
                }
            }
            out.end()?;
        }
        for position in 0..self.visited {
            out.named_u32("visited_code", self.visited(position)?.code.0)?;
        }
        out.end()
    }

    /// Admit restored scheduling records against the loaded programs and
    /// promises before exposing a runnable table or committing its storage.
    pub async fn read_snapshot<R>(
        host: &H,
        budget: &mut Budget,
        input: &mut Decoder<'_, H, R>,
        programs: &Programs<H>,
        heap: &mut Heap<H>,
        env: &mut Environments<H>,
        valid: impl Fn(&Heap<H>, Value) -> Result<bool, Fault<H::Error>>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
        H: ProgramHost + HeapHost + EnvironmentAccess<EnvironmentError = <H as Host>::Error>,
    {
        input.begin("modules")?;
        let len = input.named_size("count")?;
        let stores = ModuleStores::link(budget, programs, heap, env)?;
        if len == 0 {
            input.end()?;
            return Ok(Self {
                stores: Some(stores),
                ..Self::new()
            });
        }
        let capacity = input.named_size("capacity")?;
        if capacity < len {
            return Err(SnapshotError::Invalid);
        }
        input.require_remaining(len.checked_mul(9).ok_or(SnapshotError::Invalid)?)?;
        input.require_memory(
            budget,
            capacity
                .checked_mul(size_of::<ModuleStateSlot>())
                .ok_or(SnapshotError::Invalid)?,
        )?;
        let mut memory = budget.reserve(host, live::MemoryBytes, 0)?;
        let mut slots = pin!(Metered::extend(host, &mut memory, capacity, || host
            .module_state_buffer(capacity)))
        .await?;
        let mut owner: Option<CodeId> = None;
        let mut active = 0usize;
        let mut visited = 0usize;
        for slot in slots
            .write_funded(host, &mut memory)?
            .get_mut(..len)
            .ok_or(Fault::Capacity)?
        {
            input.begin("module_record")?;
            let tag = input.named_u8("kind")?;
            slot.record = if tag == 5 {
                let row = input.named_u32("row")?;
                let target = CodeId(input.named_u32("target")?);
                Record::Edge {
                    code: owner.ok_or(SnapshotError::Invalid)?,
                    parent_link: ParentLink::Unlinked,
                    row,
                    target,
                }
            } else {
                let code = CodeId(input.named_u32("code")?);
                let cycle = CodeId(input.named_u32("cycle")?);
                let stage = match tag & !8 {
                    0 => Stage::Linked,
                    1 => Stage::Waiting(Parents::default()),
                    2 => Stage::Running(Parents::default()),
                    3 => Stage::Done,
                    4 => Stage::Failed(input.named_value("reason")?),
                    _ => return Err(SnapshotError::Invalid),
                };
                if owner.is_some_and(|previous| previous.0 >= code.0) {
                    return Err(SnapshotError::Invalid);
                }
                owner = Some(code);
                active = active
                    .checked_add(usize::from(stage.pending()))
                    .ok_or(SnapshotError::Invalid)?;
                if !matches!(stage, Stage::Linked) {
                    visited = visited.checked_add(1).ok_or(SnapshotError::Invalid)?;
                }
                Record::Module(Node {
                    code,
                    cycle,
                    order: None,
                    role: if tag & 8 == 0 {
                        Role::Entry
                    } else {
                        Role::Unlinked
                    },
                    stage,
                })
            };
            input.end()?;
        }
        let mut result = Self {
            slots,
            stores: Some(stores),
            len,
            active,
            visited: 0,
        };
        // Each started module must occur exactly once. Rebuild the
        // reverse index from checked IDs rather than trusting offsets.
        for _ in 0..visited {
            let code = CodeId(input.named_u32("visited_code")?);
            let (at, node) = result
                .find(code, || input.check())?
                .ok_or(SnapshotError::Invalid)?;
            if matches!(node.stage, Stage::Linked) || node.order.is_some() {
                return Err(SnapshotError::Invalid);
            }
            let node = Node {
                order: Some(result.order(node)?),
                ..node
            };
            result.visit(host, &mut memory, at, node, |_| Ok(()))?;
        }
        input.end()?;
        // A private evaluation may suppress a rejection only if it belongs
        // to an importer. Every discovery edge points down the DFS order.
        for index in (0..len).rev() {
            input.check()?;
            match result.records()?.get(index).ok_or(Fault::Capacity)?.record {
                Record::Edge { code, target, .. } if code.0 > target.0 => {
                    let (at, mut node) = result
                        .find(target, || input.check())?
                        .ok_or(SnapshotError::Invalid)?;
                    if node.role == Role::Unlinked {
                        node.role = Role::Dependency;
                        result
                            .slots
                            .write_funded(host, &mut memory)?
                            .get_mut(at)
                            .ok_or(Fault::Capacity)?
                            .record = Record::Module(node);
                    }
                }
                Record::Module(node) if node.role == Role::Unlinked => {
                    return Err(SnapshotError::Invalid);
                }
                Record::Module(_) | Record::Edge { .. } => {}
                Record::Empty => return Err(SnapshotError::Invalid),
            }
        }
        memory.check(host)?;
        result.validate(input, programs, heap, env, |value| valid(heap, value))?;
        memory.keep();
        Ok(result)
    }

    /// Check the exact request rows against verified bytecode. Cross-cycle
    /// dependencies must precede this module. A waiting body owns an
    /// unclaimed promise and has at least one unfinished dependency.
    fn validate<R>(
        &self,
        input: &mut Decoder<'_, H, R>,
        programs: &Programs<H>,
        heap: &Heap<H>,
        env: &Environments<H>,
        valid: impl Fn(Value) -> Result<bool, Fault<H::Error>>,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
        H: ProgramHost + HeapHost + EnvironmentAccess<EnvironmentError = <H as Host>::Error>,
    {
        let records = self.records()?;
        for index in 0..records.len() {
            let slot = records.get(index).ok_or(Fault::Capacity)?;
            input.check()?;
            let Record::Module(node) = slot.record else {
                continue;
            };
            let program = programs.module(node.code).map_err(SnapshotError::link)?;
            let mut check = || input.check();
            let (_, root) = self
                .find(node.cycle, &mut check)?
                .ok_or(SnapshotError::Invalid)?;
            if root.cycle != root.code
                || root.order < node.order
                || (node.order.is_none() && node.cycle != node.code)
            {
                return Err(SnapshotError::Invalid);
            }
            let mut edges = self.edges(index)?.iter().map(|slot| &slot.record);
            let mut waiting = false;
            let mut asynchronous = false;
            for row in 0..program.program.sections().module_entries {
                check()?;
                if !matches!(
                    program.program.module_entry(ModuleEntryId(row)),
                    Some(ModuleEntry::Request { .. })
                ) {
                    continue;
                }
                let Some(Record::Edge {
                    code,
                    row: actual,
                    target,
                    ..
                }) = edges.next()
                else {
                    return Err(SnapshotError::Invalid);
                };
                if *code != node.code || *actual != row {
                    return Err(SnapshotError::Invalid);
                }
                let (_, mut child) = self
                    .find(*target, &mut check)?
                    .ok_or(SnapshotError::Invalid)?;
                // An abrupt walk can leave later requests unvisited.
                if matches!(node.stage, Stage::Linked | Stage::Failed(_)) {
                    continue;
                }
                if child.order.is_none() {
                    return Err(SnapshotError::Invalid);
                }
                if child.cycle == node.cycle {
                    if child.order >= node.order {
                        continue;
                    }
                } else {
                    child = self
                        .find(child.cycle, &mut check)?
                        .ok_or(SnapshotError::Invalid)?
                        .1;
                    if child.order >= node.order {
                        return Err(SnapshotError::Invalid);
                    }
                }
                waiting |= child.stage.pending();
                asynchronous |= env.module_evaluation(child.code.0, &mut check)?.is_some();
            }
            if matches!(edges.next(), Some(Record::Edge { .. })) {
                return Err(SnapshotError::Invalid);
            }
            let evaluation = env.module_evaluation(node.code.0, &mut check)?;
            let has_tla =
                jillclimb_modules::has_top_level_await(&program.program, &mut check, || {
                    SnapshotError::Invalid
                })?;
            let consistent = match node.stage {
                Stage::Linked => evaluation.is_none() && program.result.is_none(),
                Stage::Failed(reason) => {
                    // A synchronous throw cannot own a promise, including
                    // when it bypasses an async root before it starts.
                    SnapshotError::require_link(Ok(evaluation.is_none()))?;
                    valid(reason)?
                        && program
                            .result
                            .is_none_or(|r| r.is_err_and(|v| v.same_value(reason)))
                }
                Stage::Waiting(_) => {
                    if let Some(id) = evaluation {
                        let mut p = promise(heap, id).map_err(SnapshotError::link)?;
                        waiting && p.claim(Promise::new(id).1)
                    } else {
                        false
                    }
                }
                Stage::Running(_) => {
                    if let Some(id) = evaluation {
                        !waiting
                            && has_tla
                            && promise(heap, id)
                                .map_err(SnapshotError::link)?
                                .result()
                                .is_none()
                    } else {
                        false
                    }
                }
                Stage::Done => match evaluation {
                    None => !has_tla,
                    Some(id) => {
                        (has_tla || asynchronous)
                            && promise(heap, id)
                                .map_err(SnapshotError::link)?
                                .result()
                                .is_some()
                    }
                },
            };
            if programs
                .shared(node.code)
                .map_err(SnapshotError::link)?
                .is_some()
            {
                let recorded = match (node.stage, program.result) {
                    (Stage::Linked, None)
                    | (Stage::Waiting(_) | Stage::Running(_) | Stage::Done, Some(Ok(_))) => true,
                    (Stage::Failed(reason), Some(Err(error))) => reason.same_value(error),
                    _ => false,
                };
                if !recorded {
                    return Err(SnapshotError::Invalid);
                }
            }
            if !consistent {
                return Err(SnapshotError::Invalid);
            }
        }
        Ok(())
    }
}

impl<H: ModuleStateHost> Default for Modules<H> {
    fn default() -> Self {
        Self::new()
    }
}

/// Saved dependency records and the retained programs they index.
pub struct RetainedEdges<'a, H: ModuleStateHost + ProgramHost> {
    owner: &'a Modules<H>,
    programs: &'a Programs<H>,
    rows: &'a [ModuleStateSlot],
}

impl<'a, H: ModuleStateHost + ProgramHost> RetainedEdges<'a, H> {
    /// Obtain a fresh loader grant and match the root before checking retained edges.
    /// A cached leaf needs no resolver scratch or module reservation.
    pub async fn authorize<'op, B, L>(
        &self,
        host: &H,
        budget: &mut Budget,
        registry: &'op [TopLevel<B>],
        loader: &'op L,
        heap: &Heap<H>,
        pending: Pending<'_, H>,
    ) -> Result<Dispatch<'a, H, FreshRoot<'op, B, L>>, LinkError<H::Error>>
    where
        'op: 'a,
        H: HeapHost + ImportAttributes + JobHost,
        B: AsRef<[u8]> + Sync,
        L: ModuleLoader<Error = H::Error>,
    {
        // Sibling queues can use one registry and payer. Once a graph is
        // installed, only its heap can supply names for its cached instances.
        if let Some(stores) = self.owner.stores {
            heap.check_module_heap(stores.heap())?;
        }
        let programs = self.programs;
        let import = pending.import;
        let site = import_site(programs, heap, budget, &pending)?;
        let request = site.request();
        if request.module_type().is_some() && !L::STATIC_IMPORT_ATTRIBUTES.contains(&"type") {
            return Err(Fault::MissingCapability(Capability::ModuleLoader).into());
        }
        let matched = pin!(static_request(host, budget, request)).await?;
        let expected = if let Some(row) = matched {
            // A private graph can drop its edges or retain a dependency
            // without a stable identity. No future grant can prove reuse
            // in either case. Reject the promise so later jobs can run.
            let Some(code) = self.edge(host, budget, CodeId(import.referrer), row)? else {
                return Ok(Dispatch::Reject(LinkFailure::PrivateDependency));
            };
            let Some(shared) = programs.shared(code)? else {
                return Ok(Dispatch::Reject(LinkFailure::PrivateDependency));
            };
            Some(shared.identity())
        } else {
            None
        };
        let grant = pin!(GrantedRoot::resolve(host, budget, registry, loader, site)).await?;
        if expected.is_some() && grant.identity() != expected {
            return Err(Fault::InvalidState.into());
        }
        let hit = pin!(grant.lookup(self)).await?;
        Ok(match hit {
            Lookup::Fresh(grant) => Dispatch::Load(grant),
            Lookup::Cached(load) => Dispatch::Cached(AuthorizedLoad {
                load,
                modules: self.owner,
            }),
        })
    }
}

impl<H: ModuleStateHost + ProgramHost> DependencyEdges<H> for RetainedEdges<'_, H> {
    fn programs(&self) -> &Programs<H> {
        self.programs
    }

    fn has_dependencies(
        &self,
        host: &H,
        budget: &mut Budget,
        root: &Load,
    ) -> Result<bool, Fault<H::Error>> {
        self.programs.registry(budget)?;
        match Modules::<H>::lookup(self.rows, root.code(), None, || {
            budget.charge(host, Resource::Fuel, 1)
        })? {
            Position::Found(index, Record::Module(_)) => {
                let next = index.checked_add(1).ok_or(Fault::Overflow)?;
                Ok(matches!(
                    self.rows.get(next).map(|slot| &slot.record),
                    Some(Record::Edge { .. })
                ))
            }
            Position::Found(..) => Err(Fault::InvalidState),
            Position::Gap | Position::End => Ok(false),
        }
    }

    fn edge(
        &self,
        host: &H,
        budget: &mut Budget,
        code: CodeId,
        row: u32,
    ) -> Result<Option<CodeId>, Fault<H::Error>> {
        self.programs.registry(budget)?;
        match Modules::<H>::lookup(self.rows, code, Some(row), || {
            budget.charge(host, Resource::Fuel, 1)
        })? {
            Position::Found(_, Record::Edge { target, .. }) => Ok(Some(target)),
            Position::Found(..) => Err(Fault::InvalidState),
            Position::Gap | Position::End => Ok(None),
        }
    }
}

/// Independently linked evaluations can arrive out of code order. Only
/// the end position permits extending the registry without moving records.
enum Position {
    Found(usize, Record),
    Gap,
    End,
}

/// An append cursor can stage records but cannot publish the graph length.
struct Registration<'a, H: ModuleStateHost> {
    slots: &'a mut Metered<H::ModuleStateBuffer>,
    memory: Reservation<'a>,
    len: usize,
    initial: bool,
}

impl<H: ModuleStateHost + ProgramHost> Registration<'_, H> {
    async fn link(
        &mut self,
        host: &H,
        programs: &Programs<H>,
        evaluation: &Evaluation<'_>,
    ) -> Result<(), Fault<H::Error>> {
        let mut next = evaluation.linked();
        while let Some(key) = next {
            self.memory.charge_fuel(host, 1).await?;
            let node = evaluation.node(key)?;
            next = node.linked_next;
            let code = node.code;
            let prior = self.lookup(host, code, None)?;
            if node.reused != prior.is_some() {
                return Err(Fault::InvalidState);
            }
            if prior.is_none() {
                self.push(
                    host,
                    Record::Module(Node {
                        code,
                        cycle: code,
                        order: None,
                        role: if code == evaluation.entry().code() {
                            Role::Entry
                        } else {
                            Role::Dependency
                        },
                        stage: Stage::Linked,
                    }),
                )
                .await?;
            }
            let program = programs.borrowed(code)?;
            for row in 0..program.sections().module_entries {
                self.memory.charge_fuel(host, 1).await?;
                if !matches!(
                    program.module_entry(ModuleEntryId(row)),
                    Some(ModuleEntry::Request { .. })
                ) {
                    continue;
                }
                let target = evaluation.dependency(key, row)?;
                if prior.is_some() {
                    if !matches!(self.lookup(host, code, Some(row))?, Some(Record::Edge { target: stored, .. }) if stored == target)
                    {
                        return Err(Fault::InvalidState);
                    }
                } else {
                    self.push(
                        host,
                        Record::Edge {
                            code,
                            row,
                            target,
                            parent_link: ParentLink::Unlinked,
                        },
                    )
                    .await?;
                }
            }
        }
        Ok(())
    }

    async fn push(&mut self, host: &H, record: Record) -> Result<(), Fault<H::Error>> {
        let len = self.len.checked_add(1).ok_or(Fault::Overflow)?;
        if len > self.slots.capacity() {
            let old = self.slots.capacity();
            let capacity = self
                .memory
                .growth::<ModuleStateSlot, H::Error>(old, len, usize::MAX)?;
            let bytes = old
                .checked_mul(size_of::<ModuleStateSlot>())
                .ok_or(Fault::Overflow)?;
            self.memory.charge_fuel(host, capacity).await?;
            let (mut slots, mut memory) =
                pin!(Metered::reserve(host, &mut self.memory, capacity, || host
                    .module_state_buffer(capacity)))
                .await?;
            self.slots.check_payer(&memory)?;
            let previous = self.slots.read();
            memory.poll(host).map_err(jillclimb_policy::Stop::fault)?;
            let prefix = previous?.get(..self.len).ok_or(Fault::Capacity)?;
            let target = slots
                .write_funded(host, &mut memory)?
                .get_mut(..self.len)
                .ok_or(Fault::Capacity)?;
            pin!(copy_funded(host, &mut memory, prefix, target)).await?;
            if self.initial {
                let charged = memory.storage_bytes();
                memory.keep();
                self.memory.reclaim_storage(charged)?;
                self.memory.shrink(bytes)?;
            } else {
                memory.release(live::MemoryBytes, bytes)?;
                memory.keep();
            }
            *self.slots = slots;
        }
        self.slots
            .write_funded(host, &mut self.memory)?
            .get_mut(self.len)
            .ok_or(Fault::Capacity)?
            .record = record;
        self.len = len;
        Ok(())
    }

    fn lookup(
        &mut self,
        host: &H,
        code: CodeId,
        row: Option<u32>,
    ) -> Result<Option<Record>, Fault<H::Error>> {
        let rows = self.slots.read()?.get(..self.len).ok_or(Fault::Capacity)?;
        match Modules::<H>::lookup(rows, code, row, || {
            self.memory.charge(host, Resource::Fuel, 1)
        })? {
            Position::Found(_, record) => Ok(Some(record)),
            Position::Gap => Err(Fault::InvalidState),
            Position::End => Ok(None),
        }
    }
}

/// A failed rewrite retires the realm. Neither store may be substituted or
/// relocated independently after the scheduler has supplied its live links.
#[must_use]
pub struct ModuleTrace<'a, H: ModuleStateHost + ProgramHost> {
    rows: &'a mut [ModuleStateSlot],
    programs: ProgramTrace<'a, H>,
}

impl<H: ModuleStateHost + ProgramHost> ModuleTrace<'_, H> {
    pub const fn sources(&self) -> &ProgramTrace<'_, H> {
        &self.programs
    }

    pub fn compact(self, gc: &mut Gc<'_>, budget: &mut Budget) -> GcResult {
        // Nonempty rows were admitted against the program registry and its
        // payer. Authenticate that same plan and payer before rewriting.
        self.programs.compact(gc, budget)?;
        for slot in self.rows {
            slot.record.gc(gc)?;
        }
        Ok(())
    }
}

/// Opaque storage records can only be constructed by the interpreter.
#[derive(Clone, Copy, Default)]
pub struct ModuleStateSlot {
    record: Record,
    /// The first `visited` slots also index modules in evaluation order.
    visited_at: usize,
}

#[derive(Clone, Copy, Default)]
enum Record {
    #[default]
    Empty,
    Module(Node),
    Edge {
        code: CodeId,
        row: u32,
        target: CodeId,
        parent_link: ParentLink,
    },
}

impl Record {
    const fn key(&self) -> Option<(u32, Option<u32>)> {
        match self {
            Self::Empty => None,
            Self::Module(node) => Some((node.code.0, None)),
            Self::Edge { code, row, .. } => Some((code.0, Some(*row))),
        }
    }

    fn gc(&mut self, gc: &mut Gc<'_>) -> GcResult {
        gc.check()?;
        match self {
            Self::Empty => return Err(Fault::InvalidState),
            Self::Edge { code, target, .. } => {
                code.0 = gc.index(Space::Program, code.0)?;
                target.0 = gc.index(Space::Program, target.0)?;
            }
            Self::Module(node) => {
                node.code.0 = gc.index(Space::Program, node.code.0)?;
                node.cycle.0 = gc.index(Space::Program, node.cycle.0)?;
                if let Stage::Failed(reason) = &mut node.stage {
                    *reason = gc.value(*reason)?;
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Node<S = Stage> {
    code: CodeId,
    cycle: CodeId,
    order: Option<NonZeroUsize>,
    role: Role,
    stage: S,
}

impl<S: Copy> Node<S> {
    const fn with_stage<T>(self, stage: T) -> Node<T> {
        Node {
            code: self.code,
            cycle: self.cycle,
            order: self.order,
            role: self.role,
            stage,
        }
    }
}

impl Node {
    const fn active(self) -> Option<Node<Body>> {
        let body = match self.stage {
            Stage::Waiting(_) => Body::Waiting,
            Stage::Running(_) => Body::Running,
            Stage::Linked | Stage::Done | Stage::Failed(_) => return None,
        };
        Some(self.with_stage(body))
    }

    fn error<H>(
        self,
        heap: &Heap<H>,
        env: &Environments<H>,
        step: &mut impl FnMut() -> Result<(), Fault<H::Error>>,
    ) -> Result<Option<Value>, Fault<H::Error>>
    where
        H: HeapHost + EnvironmentAccess<EnvironmentError = <H as Host>::Error>,
    {
        match self.stage {
            Stage::Failed(reason) => Ok(Some(reason)),
            Stage::Done => {
                if let Some(id) = env.module_evaluation(self.code.0, step)?
                    && let Some(Settlement::Rejected(reason)) = promise(heap, id)?.result()
                {
                    return Ok(Some(reason));
                }
                Ok(None)
            }
            Stage::Linked | Stage::Waiting(_) | Stage::Running(_) => Ok(None),
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Role {
    Entry,
    Dependency,
    Unlinked,
}

#[derive(Clone, Copy)]
enum Stage {
    Linked,
    Waiting(Parents),
    Running(Parents),
    Done,
    Failed(Value),
}

impl Stage {
    const fn pending(self) -> bool {
        matches!(self, Self::Waiting(_) | Self::Running(_))
    }
}

/// Scratch links occupy the unused payload of a pending record.
#[derive(Clone, Copy, Default)]
struct Parents(Option<ParentEdge>);

#[derive(Clone, Copy)]
struct ParentEdge(NonZeroUsize);

#[derive(Clone, Copy)]
enum ParentLink {
    Unlinked,
    Next(Option<ParentEdge>),
    Back(CodeId, Option<ParentEdge>),
}

/// One postorder pass may release several siblings that throw. Its
/// reverse edges are scratch and are never serialized or reused next turn.
#[derive(Default)]
struct Rejections {
    indexed: bool,
    current: Option<CodeId>,
    back: Option<ParentEdge>,
}

impl Rejections {
    const fn start(&mut self, code: CodeId) {
        self.current = Some(code);
        self.back = None;
    }
}

/// Stage the cycle and postorder without changing the graph. Abandoning
/// a visit before publication leaves the module linked and retryable.
pub struct Visit<'a, H: ModuleStateHost> {
    modules: &'a mut Modules<H>,
    node: Node<()>,
}

impl<H: ModuleStateHost> Visit<'_, H> {
    /// The staged visit is not active until its outcome is published.
    pub const fn nested_jobs(&self) -> Option<NestedJobs<'_>> {
        self.modules.nested_jobs()
    }

    pub fn dependencies(
        &self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        env: &Environments<H>,
    ) -> Result<Readiness, Fault<H::Error>>
    where
        H: HeapHost + EnvironmentAccess<EnvironmentError = <H as Host>::Error>,
    {
        self.modules.stores(budget)?.check(budget, heap, env)?;
        self.modules
            .dependencies(host, budget, self.node.with_stage(Stage::Linked), heap, env)
    }

    /// Publish both records of the initial evaluation from the same outcome.
    /// Later async settlement changes only the stage and the promise.
    pub fn started(
        self,
        host: &H,
        budget: &mut Budget,
        programs: &mut Programs<H>,
        outcome: Outcome,
    ) -> Result<Result<Value, Value>, Fault<H::Error>>
    where
        H: ProgramHost,
    {
        let (stage, result) = match outcome {
            Outcome::Waiting(id) => (Stage::Waiting(Parents::default()), Ok(Value::Object(id))),
            Outcome::Running(id) => (Stage::Running(Parents::default()), Ok(Value::Object(id))),
            Outcome::Done => (Stage::Done, Ok(Value::Undefined)),
            Outcome::Failed(reason) => (Stage::Failed(reason), Err(reason)),
        };
        let Self { modules, node } = self;
        let registry = modules.stores(budget)?.registry();
        let code = node.code;
        let (index, _) = modules
            .find(code, || budget.charge(host, Resource::Fuel, 1))?
            .ok_or(Fault::InvalidState)?;
        let active = modules
            .active
            .checked_add(usize::from(stage.pending()))
            .ok_or(Fault::Overflow)?;
        modules.visit(host, budget, index, node.with_stage(stage), |budget| {
            programs.evaluated(host, budget, registry, code, result.map(|_| ()))
        })?;
        modules.active = active;
        Ok(result)
    }
}

#[derive(Clone, Copy)]
pub enum Outcome {
    Waiting(ObjectId),
    Running(ObjectId),
    Done,
    Failed(Value),
}

#[derive(Clone, Copy, PartialEq)]
enum Body {
    Waiting,
    Running,
}

/// The reverse edges are scratch for exactly this graph and turn.
pub struct Scan<'a, H: ModuleStateHost> {
    modules: &'a mut Modules<H>,
    index: usize,
    rejections: Rejections,
}

impl<H: ModuleStateHost> Scan<'_, H> {
    pub fn next(
        &mut self,
        host: &H,
        budget: &mut Budget,
    ) -> Result<Option<Active<'_, H>>, Fault<H::Error>> {
        self.modules.slots.check_payer(budget)?;
        if self.modules.active == 0 {
            return Ok(None);
        }
        while self.index < self.modules.visited {
            budget.charge(host, Resource::Fuel, 1)?;
            let node = self.modules.visited(self.index)?;
            self.index = self.index.checked_add(1).ok_or(Fault::Overflow)?;
            if let Some(node) = node.active() {
                return Ok(Some(Active {
                    modules: self.modules,
                    rejections: &mut self.rejections,
                    node,
                }));
            }
        }
        Ok(None)
    }
}

/// A scan exclusively borrows the graph until the body transition finishes.
pub struct Active<'a, H: ModuleStateHost> {
    modules: &'a mut Modules<H>,
    node: Node<Body>,
    rejections: &'a mut Rejections,
}

impl<'a, H: ModuleStateHost> Active<'a, H> {
    /// Running bodies advance only after the evaluation promise settles.
    /// Waiting bodies consult their own dependencies before they can run.
    pub fn advance(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        env: &Environments<H>,
    ) -> Result<Release<'a, H>, Fault<H::Error>>
    where
        H: HeapHost + EnvironmentAccess<EnvironmentError = <H as Host>::Error>,
    {
        self.modules.stores(budget)?.check(budget, heap, env)?;
        let code = self.node.code;
        let id = env
            .module_evaluation(code.0, || budget.charge(host, Resource::Fuel, 1))?
            .ok_or(Fault::InvalidState)?;
        if let Some(result) = promise(heap, id)?.result() {
            if matches!(self.node.stage, Body::Running) && matches!(result, Settlement::Rejected(_))
            {
                return Ok(Release::Complete(Completion {
                    active: self,
                    id,
                    result: Conclusion::Rejected,
                }));
            }
            // A waiting parent can already have rejected with its child.
            self.finish(host, budget, heap, id)?;
            return Ok(Release::Continue);
        }
        match self.node.stage {
            Body::Running => Ok(Release::Continue),
            Body::Waiting => Ok(
                match self.modules.dependencies(
                    host,
                    budget,
                    self.node.with_stage(Stage::Waiting(Parents::default())),
                    heap,
                    env,
                )? {
                    Readiness::Waiting => Release::Continue,
                    Readiness::Rejected(reason) => Release::Complete(Completion {
                        active: self,
                        id,
                        result: Conclusion::Pending(Err(reason)),
                    }),
                    Readiness::Ready => Release::Ready(Released { active: self, id }),
                },
            ),
        }
    }

    /// Settle ancestors before a sibling can enqueue a reaction. Retire
    /// them at their regular postorder positions so siblings can still run.
    async fn reject_parents(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        env: &Environments<H>,
        jobs: &mut Jobs<H>,
        reason: Value,
    ) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost
            + EnvironmentAccess<EnvironmentError = <H as Host>::Error>
            + JobHost<RequestOwner = jillclimb_heap::RequestOwner>,
    {
        self.rejections.start(self.node.code);
        loop {
            let next = pin!(
                self.modules
                    .next_rejected_parent(host, budget, self.rejections)
            )
            .await?;
            let Some(parent) = next else { return Ok(()) };
            let id = env
                .module_evaluation(parent.0, || budget.charge(host, Resource::Fuel, 1))?
                .ok_or(Fault::InvalidState)?;
            // Shared ancestors and repeated requests keep the first error.
            if promise(heap, id)?.result().is_none() {
                pin!(settle(host, budget, heap, jobs, id, Err(reason))).await?;
            }
        }
    }

    fn finish(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        id: ObjectId,
    ) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        if self.node.role == Role::Dependency {
            heap.observe_dependency(host, budget, id, move |budget| {
                self.modules
                    .prepare_update(host, budget, self.node, Stage::Done)
            })
        } else {
            self.modules.update(host, budget, self.node, Stage::Done)
        }
    }
}

pub enum Release<'a, H: ModuleStateHost> {
    Continue,
    Complete(Completion<'a, H>),
    Ready(Released<'a, H>),
}

/// The evaluation capability belongs to this body even while the VM runs it.
pub struct Released<'a, H: ModuleStateHost> {
    active: Active<'a, H>,
    id: ObjectId,
}

impl<'a, H: ModuleStateHost> Released<'a, H> {
    pub const fn code(&self) -> CodeId {
        self.active.node.code
    }

    pub const fn synchronous(self, result: Result<(), Value>) -> Completion<'a, H> {
        Completion {
            active: self.active,
            id: self.id,
            result: Conclusion::Pending(result),
        }
    }

    pub fn running(
        self,
        host: &H,
        budget: &mut Budget,
        top: ObjectId,
    ) -> Result<(), Fault<H::Error>> {
        if top != self.id {
            return Err(Fault::InvalidState);
        }
        self.active.modules.update(
            host,
            budget,
            self.active.node,
            Stage::Running(Parents::default()),
        )
    }
}

/// Only a released body or a rejected dependency can settle this promise.
pub struct Completion<'a, H: ModuleStateHost> {
    active: Active<'a, H>,
    id: ObjectId,
    result: Conclusion,
}

enum Conclusion {
    Pending(Result<(), Value>),
    Rejected,
}

impl<H> Completion<'_, H>
where
    H: ModuleStateHost
        + HeapHost
        + JobHost<RequestOwner = jillclimb_heap::RequestOwner>
        + EnvironmentAccess<EnvironmentError = <H as Host>::Error>,
{
    pub async fn settle(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        env: &Environments<H>,
        jobs: &mut Jobs<H>,
    ) -> Result<(), Fault<H::Error>> {
        self.active
            .modules
            .stores(budget)?
            .check(budget, heap, env)?;
        let rejected = match self.result {
            Conclusion::Rejected => {
                let Some(Settlement::Rejected(reason)) = promise(heap, self.id)?.result() else {
                    return Err(Fault::InvalidState);
                };
                Some(reason)
            }
            Conclusion::Pending(result) => result.err(),
        };
        if let Some(reason) = rejected {
            pin!(
                self.active
                    .reject_parents(host, budget, heap, env, jobs, reason)
            )
            .await?;
        }
        if let Conclusion::Pending(result) = self.result {
            pin!(settle(host, budget, heap, jobs, self.id, result)).await?;
        }
        self.active.finish(host, budget, heap, self.id)
    }
}

/// Only a fresh load needs a graph. A module evaluation that threw is
/// already complete and must keep its original exception on reuse.
pub enum Dispatch<'a, H: ModuleStateHost, M> {
    Load(M),
    Cached(AuthorizedLoad<'a, H>),
    Reject(LinkFailure),
}

/// The queue head inspected under the running realm's grant. Neither a raw
/// job nor a restored record is sufficient to expose a dynamic request.
pub struct Pending<'a, H: JobHost> {
    jobs: &'a Jobs<H>,
    import: Import,
    _grant: &'a ImportGrant,
}

impl<H: JobHost> Pending<'_, H> {
    pub const fn import(&self) -> Import {
        self.import
    }
}

/// A cached grant borrows the same module graph through dispatch. A
/// registry match alone cannot prevent an intervening change in outcome.
pub struct AuthorizedLoad<'a, H: ModuleStateHost> {
    load: CheckedLoad<'a>,
    modules: &'a Modules<H>,
}

impl<H: ModuleStateHost> AuthorizedLoad<'_, H> {
    pub fn prior(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        env: &Environments<H>,
    ) -> Result<Result<ModuleResult, Value>, Fault<H::Error>>
    where
        H: HeapHost + EnvironmentAccess<EnvironmentError = <H as Host>::Error>,
    {
        let load = self.load.into_load(budget, heap)?;
        let result = match self
            .modules
            .prior(host, budget, load.code(), heap, env, false)?
        {
            Prior::Throw(reason) => Err(reason),
            Prior::Return(evaluation) => load.result().map(|namespace| ModuleResult {
                namespace,
                evaluation,
            }),
        };
        Ok(result)
    }
}

/// The module scope owns the evaluation promise for an asynchronous
/// graph, even if evaluation has already fulfilled or rejected.
#[derive(Clone, Copy)]
pub struct ModuleResult {
    pub namespace: ObjectId,
    pub evaluation: Option<ObjectId>,
}

pub enum Prior {
    Return(Option<ObjectId>),
    Throw(Value),
}

pub enum Readiness {
    Ready,
    Waiting,
    Rejected(Value),
}

/// Inspect only the head of the FIFO. A loader grant is scoped to the
/// primary realm, even if other ready jobs belong to secondary realms.
pub fn pending<'a, H>(
    jobs: &'a Jobs<H>,
    imports: Option<&'a ImportGrant>,
) -> Result<Option<Pending<'a, H>>, Fault<H::Error>>
where
    H: JobHost,
{
    let Some(Job::Import(import)) = jobs.peek()? else {
        return Ok(None);
    };
    // A restored FIFO can contain a request from a more permissive host.
    let grant = imports.ok_or(Fault::MissingCapability(Capability::ModuleLoader))?;
    Ok(Some(Pending {
        jobs,
        import,
        _grant: grant,
    }))
}

/// A restored load needs the current host's consent before a resolver can
/// see its guest-controlled specifier. Generated code supplies its origin.
pub fn request<'a, H>(
    programs: &'a Programs<H>,
    heap: &'a Heap<H>,
    budget: &Budget,
    pending: &'a Pending<'_, H>,
) -> Result<DynamicRequest<'a>, Fault<H::Error>>
where
    H: HeapHost + ProgramHost + ImportAttributes + JobHost,
{
    Ok(import_site(programs, heap, budget, pending)?.into_request())
}

fn import_site<'a, H>(
    programs: &'a Programs<H>,
    heap: &'a Heap<H>,
    budget: &Budget,
    pending: &'a Pending<'_, H>,
) -> Result<ImportSite<'a, H>, Fault<H::Error>>
where
    H: HeapHost + ProgramHost + ImportAttributes + JobHost,
{
    heap.check_programs(programs.registry(budget)?)?;
    heap.check_jobs(pending.jobs, budget)?;
    let import = pending.import;
    let id = CodeId(import.referrer);
    if heap.realm_of(import.promise)? != RealmId::PRIMARY {
        return Err(Fault::InvalidState);
    }
    if import.name.module_type.is_some() && !H::SUPPORTS_TYPE {
        return Err(Fault::MissingCapability(Capability::ModuleLoader));
    }
    ImportSite::new(programs, heap, budget, id, import.name)
}

/// Match the whole static request, including its decoded attribute. The
/// resolver must grant the identity originally linked to this request.
async fn static_request<H>(
    host: &H,
    budget: &mut Budget,
    request: &DynamicRequest<'_>,
) -> Result<Option<u32>, Fault<H::Error>>
where
    H: Host,
{
    let source = request.referrer();
    for row in 0..source.sections().module_entries {
        budget.charge_fuel(host, 1).await?;
        let Some(name) = module_specifier(source, row) else {
            continue;
        };
        if !same_text(host, budget, name, request.specifier()).await? {
            continue;
        }
        let next = row.checked_add(1).ok_or(Fault::Overflow)?;
        if let Some(ModuleEntry::Attribute { key, value }) =
            source.module_entry(ModuleEntryId(next))
        {
            let Some(wanted) = request.module_type() else {
                continue;
            };
            let more = next.checked_add(1).ok_or(Fault::Overflow)?;
            if matches!(
                source.module_entry(ModuleEntryId(more)),
                Some(ModuleEntry::Attribute { .. })
            ) {
                continue;
            }
            let (Some(Constant::String(a)), Some(Constant::String(b))) =
                (source.constant(key), source.constant(value))
            else {
                return Err(Fault::InvalidState);
            };
            if !same_text(
                host,
                budget,
                source.text(a).ok_or(Fault::InvalidState)?,
                &b"type".map(u16::from),
            )
            .await?
                || !same_text(
                    host,
                    budget,
                    source.text(b).ok_or(Fault::InvalidState)?,
                    wanted,
                )
                .await?
            {
                continue;
            }
        } else if request.module_type().is_some() {
            continue;
        }
        return Ok(Some(row));
    }
    Ok(None)
}

async fn same_text<H>(
    host: &H,
    budget: &mut Budget,
    units: impl ExactSizeIterator<Item = u16>,
    expected: &[u16],
) -> Result<bool, Fault<H::Error>>
where
    H: Host,
{
    if units.len() != expected.len() {
        return Ok(false);
    }
    for (a, &b) in units.zip(expected) {
        budget.charge_fuel(host, 1).await?;
        if a != b {
            return Ok(false);
        }
    }
    Ok(true)
}

pub fn promise<H>(heap: &Heap<H>, id: ObjectId) -> Result<Promise, Fault<H::Error>>
where
    H: HeapHost,
{
    let ObjectKind::Promise(state) = heap.kind(id)? else {
        return Err(Fault::InvalidState);
    };
    Ok(state)
}

/// The scope retains this capability while the body waits for its children.
/// A future async body will attach its completion reaction to the same promise.
pub async fn defer<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    env: &mut Environments<H>,
    module: Instance,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost + EnvironmentAccess<EnvironmentError = <H as Host>::Error>,
{
    let selected = env.evaluation_target(budget, module.scope(), module.code())?;
    if selected
        .into_promise(budget, heap.current_results(budget)?)?
        .is_some()
    {
        return Err(Fault::InvalidState);
    }
    budget.poll(host).map_err(jillclimb_policy::Stop::fault)?;
    let prototype = heap.intrinsic(Intrinsic::PromisePrototype)?;
    pin!(heap.reserve(host, budget, 1, 0)).await?;
    let mut batch = heap.batch();
    let id = jillclimb_promise_objects::new_promise(host, budget, &mut batch, prototype)?.promise();
    env.start_module(host, budget, module.scope(), module.code().0, id)?;
    batch.commit();
    Ok(id)
}

/// Rejection and synchronous completion of a pending ancestor cannot call
/// guest code. Only enqueue the existing reactions, in registration order.
async fn settle<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    jobs: &mut Jobs<H>,
    id: ObjectId,
    result: Result<(), Value>,
) -> Result<(), Fault<H::Error>>
where
    H: HeapHost + JobHost<RequestOwner = jillclimb_heap::RequestOwner>,
{
    let mut state = promise(heap, id)?;
    let pair = Promise::new(id).1;
    if !state.claim(pair) {
        return Err(Fault::InvalidState);
    }
    let result = match result {
        Ok(()) => Settlement::Fulfilled(Value::Undefined),
        Err(reason) => Settlement::Rejected(reason),
    };
    pin!(jillclimb_promise_objects::settle(
        host, budget, heap, jobs, state, pair, result
    ))
    .await
}
