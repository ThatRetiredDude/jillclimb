//! Realm-local scheduling of cyclic module records. Retain resolved guest
//! links, never registry keys or authority to ask a loader for new code.
#![no_std]

use core::future::Future;
use core::num::NonZeroUsize;
use core::pin::pin;

use jillclimb_bytecode::{ModuleEntry, ModuleEntryId};
use jillclimb_environment::{EnvironmentAccess, Environments};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_heap_storage::Storage;
use jillclimb_intrinsic::Intrinsic;
use jillclimb_jobs::{JobHost, Jobs, Promise, Settlement};
use jillclimb_module_graph::{Evaluation, ModuleSlot};
use jillclimb_modules::Instance;
use jillclimb_policy::{Budget, Fault, Host, Resource};
use jillclimb_programs::{CodeId, ProgramHost, Programs};
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError, Writer};
use jillclimb_value::{ObjectId, Value};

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
    slots: Storage<H::ModuleStateBuffer>,
    len: usize,
    visited: usize,
    active: usize,
}

impl<H: ModuleStateHost> Modules<H> {
    pub const fn new() -> Self {
        Self {
            slots: Storage::empty(),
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

    /// Keep edges for dynamic imports, shared instances and async dependencies.
    /// Changed resolutions cannot silently replace an existing live cell.
    pub async fn register<S>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        programs: &Programs<H>,
        evaluation: &mut Evaluation<S>,
    ) -> Result<(), Fault<H::Error>>
    where
        H: ProgramHost,
        S: AsRef<[ModuleSlot]> + Send,
    {
        let mut next = evaluation.linked();
        while let Some(key) = next {
            budget.charge_fuel(host, 1).await?;
            let node = evaluation.node(key)?;
            next = node.linked_next;
            let code = node.code;
            let prior = self.find(code, || budget.charge(host, Resource::Fuel, 1))?;
            if node.reused != prior.is_some() {
                return Err(Fault::InvalidState);
            }
            if prior.is_none() {
                self.push(
                    host,
                    budget,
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
                budget.charge_fuel(host, 1).await?;
                if !matches!(
                    program.module_entry(ModuleEntryId(row)),
                    Some(ModuleEntry::Request { .. })
                ) {
                    continue;
                }
                let target = evaluation.dependency(key, row)?;
                if prior.is_some() {
                    if self.edge(host, budget, code, row)? != Some(target) {
                        return Err(Fault::InvalidState);
                    }
                } else {
                    self.push(host, budget, Record::Edge { code, row, target })
                        .await?;
                }
            }
        }
        Ok(())
    }

    async fn push(
        &mut self,
        host: &H,
        budget: &mut Budget,
        record: Record,
    ) -> Result<(), Fault<H::Error>> {
        let len = self.len.checked_add(1).ok_or(Fault::Overflow)?;
        if len > self.slots.capacity() {
            let old = self.slots.capacity();
            let capacity = budget.growth::<ModuleStateSlot, H::Error>(old, len, usize::MAX)?;
            let bytes = old
                .checked_mul(size_of::<ModuleStateSlot>())
                .ok_or(Fault::Overflow)?;
            budget.charge_fuel(host, capacity).await?;
            let (buffer, mut memory) =
                pin!(budget.storage(host, capacity, || host.module_state_buffer(capacity))).await?;
            let mut slots = Storage::accepted(buffer, capacity);
            pin!(slots.copy_prefix_from(host, &mut memory, &self.slots, self.len)).await?;
            memory.release(Resource::MemoryBytes, bytes)?;
            self.slots = slots;
            memory.keep();
        }
        self.slots
            .write()?
            .get_mut(self.len)
            .ok_or(Fault::Capacity)?
            .record = record;
        self.len = len;
        Ok(())
    }

    fn records(&self) -> Result<&[ModuleStateSlot], Fault<H::Error>> {
        self.slots.read()?.get(..self.len).ok_or(Fault::Capacity)
    }

    /// Search by code and request row. Reauthorizing every import must
    /// not rescan all earlier edges on each request. The module header
    /// sorts before its edges, which are recorded in source order.
    fn lookup<P>(
        &self,
        code: CodeId,
        row: Option<u32>,
        mut step: impl FnMut() -> Result<(), P>,
    ) -> Result<Option<(usize, Record)>, P>
    where
        P: From<Fault<H::Error>>,
    {
        let rows = self.records()?;
        let (mut low, mut high) = (0, rows.len());
        while low < high {
            step()?;
            let middle = usize::midpoint(low, high);
            let record = rows.get(middle).ok_or(Fault::InvalidState)?.record;
            let found = match record {
                Record::Module(node) => (node.code.0, None),
                Record::Edge { code, row, .. } => (code.0, Some(row)),
                Record::Empty => return Err(Fault::InvalidState.into()),
            };
            match found.cmp(&(code.0, row)) {
                core::cmp::Ordering::Less => low = middle.checked_add(1).ok_or(Fault::Overflow)?,
                core::cmp::Ordering::Greater => high = middle,
                core::cmp::Ordering::Equal => return Ok(Some((middle, record))),
            }
        }
        Ok(None)
    }

    fn find<P>(
        &self,
        code: CodeId,
        step: impl FnMut() -> Result<(), P>,
    ) -> Result<Option<(usize, Node)>, P>
    where
        P: From<Fault<H::Error>>,
    {
        match self.lookup(code, None, step)? {
            Some((index, Record::Module(node))) => Ok(Some((index, node))),
            Some(_) => Err(Fault::InvalidState.into()),
            None => Ok(None),
        }
    }

    /// A cached leaf needs no resolver scratch or module reservation.
    pub fn has_dependencies(
        &self,
        host: &H,
        budget: &mut Budget,
        code: CodeId,
    ) -> Result<bool, Fault<H::Error>> {
        let Some((index, _)) = self.find(code, || budget.charge(host, Resource::Fuel, 1))? else {
            return Ok(false);
        };
        Ok(matches!(
            self.edges(index)?.first().map(|slot| &slot.record),
            Some(Record::Edge { .. })
        ))
    }

    pub fn edge(
        &self,
        host: &H,
        budget: &mut Budget,
        code: CodeId,
        row: u32,
    ) -> Result<Option<CodeId>, Fault<H::Error>> {
        match self.lookup(code, Some(row), || budget.charge(host, Resource::Fuel, 1))? {
            Some((_, Record::Edge { target, .. })) => Ok(Some(target)),
            Some(_) => Err(Fault::InvalidState),
            None => Ok(None),
        }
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

    pub fn stage<P>(
        &self,
        code: CodeId,
        work: impl FnMut() -> Result<(), P>,
    ) -> Result<Option<Stage>, P>
    where
        P: From<Fault<H::Error>>,
    {
        Ok(self.find(code, work)?.map(|(_, node)| node.stage))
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
        let mut step = || budget.charge(host, Resource::Fuel, 1);
        let Some((_, mut node)) = self.find(code, &mut step)? else {
            return Ok(Prior::Return(env.module_evaluation(code.0, &mut step)?));
        };
        if node.cycle != code {
            if dependency && let Some(reason) = node.error(heap, env, &mut step)? {
                return Ok(Prior::Throw(reason));
            }
            node = self
                .find(node.cycle, &mut step)?
                .ok_or(Fault::InvalidState)?
                .1;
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
    ) -> Result<Stage, Fault<H::Error>> {
        let (index, mut node) = self
            .find(code, || budget.charge(host, Resource::Fuel, 1))?
            .ok_or(Fault::InvalidState)?;
        if matches!(node.stage, Stage::Linked) {
            node.cycle = cycle;
            if !dependency {
                node.role = Role::Entry;
            }
            self.visit(index, node)?;
        }
        Ok(node.stage)
    }

    fn visit(&mut self, index: usize, mut node: Node) -> Result<(), Fault<H::Error>> {
        let order = NonZeroUsize::MIN
            .checked_add(self.visited)
            .ok_or(Fault::Overflow)?;
        if node.order.is_some() || order.get() > self.len {
            return Err(Fault::InvalidState);
        }
        node.order = Some(order);
        let slots = self.slots.write()?;
        slots.get_mut(index).ok_or(Fault::Capacity)?.record = Record::Module(node);
        slots
            .get_mut(self.visited)
            .ok_or(Fault::Capacity)?
            .visited_at = index;
        self.visited = order.get();
        Ok(())
    }

    fn visited(&self, position: usize) -> Result<Node, Fault<H::Error>> {
        let rows = self.records()?;
        let at = rows.get(position).ok_or(Fault::InvalidState)?.visited_at;
        let Record::Module(node) = rows.get(at).ok_or(Fault::InvalidState)?.record else {
            return Err(Fault::InvalidState);
        };
        Ok(node)
    }

    pub fn update(
        &mut self,
        host: &H,
        budget: &mut Budget,
        code: CodeId,
        stage: Stage,
    ) -> Result<(), Fault<H::Error>> {
        let (index, mut node) = self
            .find(code, || budget.charge(host, Resource::Fuel, 1))?
            .ok_or(Fault::InvalidState)?;
        let active = self
            .active
            .checked_sub(usize::from(node.stage.pending()))
            .and_then(|n| n.checked_add(usize::from(stage.pending())))
            .ok_or(Fault::InvalidState)?;
        node.stage = stage;
        self.slots
            .write()?
            .get_mut(index)
            .ok_or(Fault::Capacity)?
            .record = Record::Module(node);
        self.active = active;
        Ok(())
    }

    /// The FIFO reaction that completes a child also releases newly ready
    /// ancestors. Scan in evaluation order without scheduling extra ticks.
    pub fn next(
        &self,
        host: &H,
        budget: &mut Budget,
        index: &mut usize,
    ) -> Result<Option<Active>, Fault<H::Error>> {
        if self.active == 0 {
            return Ok(None);
        }
        while *index < self.visited {
            budget.charge(host, Resource::Fuel, 1)?;
            let node = self.visited(*index)?;
            *index = index.checked_add(1).ok_or(Fault::Overflow)?;
            if node.stage.pending() {
                return Ok(Some(Active {
                    code: node.code,
                    stage: node.stage,
                    internal: node.role == Role::Dependency,
                }));
            }
        }
        Ok(None)
    }

    pub fn dependencies(
        &self,
        host: &H,
        budget: &mut Budget,
        code: CodeId,
        heap: &Heap<H>,
        env: &Environments<H>,
    ) -> Result<Readiness, Fault<H::Error>>
    where
        H: HeapHost + EnvironmentAccess<EnvironmentError = <H as Host>::Error>,
    {
        let mut step = || budget.charge(host, Resource::Fuel, 1);
        let Some((index, parent)) = self.find(code, &mut step)? else {
            return Ok(Readiness::Ready);
        };
        let mut result = Readiness::Ready;
        for entry in self.edges(index)? {
            step()?;
            let Record::Edge { target, .. } = entry.record else {
                break;
            };
            let (_, mut child) = self.find(target, &mut step)?.ok_or(Fault::InvalidState)?;
            // During the first walk, a request for a body with no
            // postorder yet is an edge back to an open DFS ancestor.
            if child.order.is_none() && matches!(parent.stage, Stage::Linked) {
                continue;
            }
            if child.cycle == parent.cycle {
                // A back edge to an evaluating ancestor never waits for it.
                if child.order >= parent.order {
                    continue;
                }
            } else if child.cycle != child.code {
                child = self
                    .find(child.cycle, &mut step)?
                    .ok_or(Fault::InvalidState)?
                    .1;
            }
            match child.stage {
                Stage::Waiting | Stage::Running => result = Readiness::Waiting,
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

    /// Write the same ordered links and capacity so future growth and
    /// guest fuel costs stay identical on both sides of a checkpoint.
    pub fn write_snapshot<W>(
        &self,
        out: &mut Encoder<'_, H, W>,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        W: Writer,
    {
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
                        Stage::Waiting => 1,
                        Stage::Running => 2,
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

    pub async fn read_snapshot<R>(
        host: &H,
        budget: &mut Budget,
        input: &mut Decoder<'_, H, R>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        input.begin("modules")?;
        let len = input.named_size("count")?;
        if len == 0 {
            input.end()?;
            return Ok(Self::new());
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
        let mut memory = budget.reserve(host, Resource::MemoryBytes, 0)?;
        let buffer =
            pin!(memory.extend_storage(host, capacity, || host.module_state_buffer(capacity)))
                .await?;
        let mut slots = Storage::accepted(buffer, capacity);
        let mut owner: Option<CodeId> = None;
        let mut active = 0usize;
        let mut visited = 0usize;
        for slot in slots.write()?.get_mut(..len).ok_or(Fault::Capacity)? {
            input.begin("module_record")?;
            let tag = input.named_u8("kind")?;
            slot.record = if tag == 5 {
                let row = input.named_u32("row")?;
                let target = CodeId(input.named_u32("target")?);
                Record::Edge {
                    code: owner.ok_or(SnapshotError::Invalid)?,
                    row,
                    target,
                }
            } else {
                let code = CodeId(input.named_u32("code")?);
                let cycle = CodeId(input.named_u32("cycle")?);
                let stage = match tag & !8 {
                    0 => Stage::Linked,
                    1 => Stage::Waiting,
                    2 => Stage::Running,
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
            result.visit(at, node)?;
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
                            .write()?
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
        memory.keep();
        Ok(result)
    }

    /// Check the exact request rows against verified bytecode. Cross-cycle
    /// dependencies must precede this module. A waiting body owns an
    /// unclaimed promise and has at least one unfinished dependency.
    pub fn validate<R>(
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
                Stage::Waiting => {
                    if let Some(id) = evaluation {
                        let mut p = promise(heap, id).map_err(SnapshotError::link)?;
                        waiting && p.claim(Promise::new(id).1)
                    } else {
                        false
                    }
                }
                Stage::Running => {
                    if let Some(id) = evaluation {
                        has_tla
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
                    | (Stage::Waiting | Stage::Running | Stage::Done, Some(Ok(_))) => true,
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
    },
}

#[derive(Clone, Copy)]
struct Node {
    code: CodeId,
    cycle: CodeId,
    order: Option<NonZeroUsize>,
    role: Role,
    stage: Stage,
}

impl Node {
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
            Stage::Linked | Stage::Waiting | Stage::Running => Ok(None),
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
pub enum Stage {
    Linked,
    Waiting,
    Running,
    Done,
    Failed(Value),
}

impl Stage {
    const fn pending(self) -> bool {
        matches!(self, Self::Waiting | Self::Running)
    }
}

pub struct Active {
    pub code: CodeId,
    pub stage: Stage,
    pub internal: bool,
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

pub fn promise<H>(heap: &Heap<H>, id: ObjectId) -> Result<Promise, Fault<H::Error>>
where
    H: HeapHost,
{
    let ObjectKind::Promise(state) = heap.kind(id)? else {
        return Err(Fault::InvalidState);
    };
    Ok(state)
}

pub fn observe<H>(heap: &mut Heap<H>, id: ObjectId) -> Result<(), Fault<H::Error>>
where
    H: HeapHost,
{
    let mut state = promise(heap, id)?;
    if !state.observe() {
        return Err(Fault::InvalidState);
    }
    heap.set_kind(id, ObjectKind::Promise(state))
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
pub async fn settle<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    jobs: &mut Jobs<H>,
    id: ObjectId,
    result: Result<(), Value>,
) -> Result<(), Fault<H::Error>>
where
    H: HeapHost + JobHost,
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
