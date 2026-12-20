//! Immutable code retained by closures and modules in a single realm.

#![no_std]
#![forbid(unsafe_code)]

use core::fmt;
use core::future::Future;
use core::mem;
use core::num::NonZeroU32;
use core::pin::pin;

use climb_identity::{Identity, Issuer, Stamp};
use jillclimb_bytecode::{
    CodeHost, CompileOptions, Constant, ConstantId, Function, FunctionId, Goal, Layout, Program,
    ReservedProgram, SavedHeader, Sections, SnapshotOrigin, SourceEncoding, Target,
};
use jillclimb_gc::{Gc, Result as GcResult, Space};
use jillclimb_heap::{Heap, HeapHost, ModuleHeap};
use jillclimb_heap_storage::Metered;
use jillclimb_module_owner::Registration;
use jillclimb_policy::{Account, Budget, Fault, Host, Resource, live};
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError, SnapshotRecordError, Writer};
use jillclimb_value::{ModuleIdentity, ModuleName, ObjectId, StringId, Value};

pub use jillclimb_module_owner::Registry;
pub use jillclimb_module_owner::ScriptOrModule;
pub use jillclimb_value::CodeId;

// The count fits u32, so no row occupies the maximum index.
const NO_CHILD: NonZeroU32 = NonZeroU32::MAX;

static CALLBACKS: Issuer = Issuer::new();

/// Return exclusively owned, initialized slots. Both slice views must expose
/// the same stable storage. A pending request must release storage on drop.
pub trait ProgramHost: Host + CodeHost<CodeError = <Self as Host>::Error> {
    type ProgramBuffer: AsRef<[ProgramSlot<Self::BytecodeBuffer>]>
        + AsMut<[ProgramSlot<Self::BytecodeBuffer>]>
        + Send
        + Sync;

    fn program_buffer(
        &self,
        slots: usize,
    ) -> impl Future<Output = Result<Self::ProgramBuffer, Self::Error>> + Send;
}

/// Code references are local to this realm and remain stable across growth.
pub struct Programs<H: ProgramHost> {
    slots: Metered<H::ProgramBuffer>,
    table: Table,
    issued: u64,
    module_owner: ModuleOwner,
}

/// Keep program indices fixed until the corresponding plan relocates them.
#[must_use]
pub struct ProgramTrace<'a, H: ProgramHost> {
    programs: &'a mut Programs<H>,
    key: jillclimb_gc::TraceKey,
}

impl<H: ProgramHost> ProgramTrace<'_, H> {
    /// Frame decoding still needs the original indices before relocation.
    pub const fn programs(&self) -> &Programs<H> {
        self.programs
    }

    pub fn visit(&self, id: u32, gc: &mut Gc<'_>) -> GcResult {
        self.key.visit(id, gc, |gc| {
            let index = usize::try_from(id).map_err(|_| Fault::Overflow)?;
            Rows::new(self.programs.table, self.programs.slots.read()?)?
                .at(index)?
                .gc(gc)?;
            Ok(())
        })
    }

    pub fn compact(self, gc: &mut Gc<'_>, budget: &mut Budget) -> GcResult {
        if !self.key.planned(gc) {
            return Err(Fault::InvalidState);
        }
        self.programs.relocate(gc, budget)
    }
}

impl<H: ProgramHost> Programs<H> {
    pub const fn new() -> Self {
        Self {
            slots: Metered::empty(),
            table: Table::Empty,
            issued: 0,
            module_owner: ModuleOwner::Empty,
        }
    }

    pub fn gc_len(&self) -> GcResult<usize> {
        if matches!(self.table, Table::Interrupted) {
            return Err(Fault::InvalidState);
        }
        usize::try_from(self.table.count()).map_err(|_| Fault::Overflow)
    }

    pub fn gc_borrowed(&self, id: CodeId) -> GcResult<Program<&[u8]>> {
        let index = usize::try_from(id.0).map_err(|_| Fault::Overflow)?;
        Rows::new(self.table, self.slots.read()?)?
            .at(index)?
            .borrowed()
    }

    /// Reimport must find the same module, namespace and evaluation result.
    pub fn gc_roots(&mut self, gc: &mut Gc<'_>) -> GcResult<ProgramTrace<'_, H>> {
        let key = gc.bind(Space::Program, self.gc_len()?)?;
        for id in 0..self.table.count() {
            gc.check()?;
            if self.gc_borrowed(CodeId(id))?.options().goal == Goal::Module {
                gc.index(Space::Program, id)?;
            }
        }
        Ok(ProgramTrace {
            programs: self,
            key,
        })
    }

    fn relocate(&mut self, gc: &mut Gc<'_>, budget: &mut Budget) -> GcResult {
        budget.status()?;
        self.check_payer(budget)?;
        let owner = match self.table {
            Table::Retained(owner, _) => owner,
            Table::Empty => return Ok(()),
            Table::Interrupted | Table::Parked(..) => return Err(Fault::InvalidState),
        };
        let registry = *owner.registry();
        let mut count = 0;
        // Visit, reassign and move on the same authenticated host view.
        let slots = self.slots.write_funded(gc.cancellation(), budget)?;
        for id in 0..self.table.count() {
            gc.check()?;
            let index = usize::try_from(id).map_err(|_| Fault::Overflow)?;
            if let Some(target) = gc.mapped(Space::Program, id)? {
                if target != count {
                    return Err(Fault::InvalidState);
                }
                let dest = usize::try_from(target).map_err(|_| Fault::Overflow)?;
                if target != id && slots.get(dest).ok_or(Fault::Capacity)?.0.is_some() {
                    return Err(Fault::InvalidState);
                }
                let row = ProgramSlot::edit(slots, index, Some(registry))?;
                let (record, meta) = row.gc(gc)?;
                let position = Assigned::new(CodeId(target), registry, meta)?;
                // Only a complete rewrite may resolve or reissue these indices.
                self.table = Table::Interrupted;
                row.position = Position::Ready(position);
                row.record = record;
                if target != id {
                    let slot = mem::take(slots.get_mut(index).ok_or(Fault::Capacity)?);
                    *slots.get_mut(dest).ok_or(Fault::Capacity)? = slot;
                }
                count = target.checked_add(1).ok_or(Fault::Overflow)?;
            } else {
                let row = ProgramSlot::edit(slots, index, Some(registry))?;
                if row.code.options().goal == Goal::Module {
                    return Err(Fault::InvalidState);
                }
                let bytes = row.code.byte_len();
                self.table = Table::Interrupted;
                *slots.get_mut(index).ok_or(Fault::Capacity)? = ProgramSlot::default();
                budget.release(live::MemoryBytes, bytes)?;
            }
        }
        // Preserve the registry and payer even after collecting the final script.
        if count == 0 {
            let bytes = mem::size_of_val(slots);
            self.slots = Metered::empty();
            budget.release(live::MemoryBytes, bytes)?;
        }
        self.table = Table::Retained(owner, count);
        Ok(())
    }

    /// Hold one complete, verified image for all reads in a lookup.
    pub fn borrowed(&self, id: CodeId) -> Result<Program<&[u8]>, Fault<H::Error>> {
        self.slot(id)?.borrowed()
    }

    /// Module scopes and cached import.meta identities refer to one live heap.
    /// Check the reverse link even if the candidate heap is still empty.
    pub fn check_module_heap(&self, heap: &Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self.module_owner {
            ModuleOwner::Empty => Ok(()),
            ModuleOwner::Restored => Err(Fault::InvalidState),
            ModuleOwner::Live(owner) => heap.check_module_heap(owner),
        }
    }

    /// Link both destinations before returning the exact admitted module.
    /// Its borrow excludes table replacement while declarations are installed.
    pub fn install_module(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        id: CodeId,
    ) -> Result<Installed<'_, H>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.status()?;
        let registration = self.registration(budget)?;
        self.check_module_heap(heap)?;
        let owner = heap.module_heap(budget)?;
        let index = usize::try_from(id.0).map_err(|_| Fault::Overflow)?;
        let rows = Rows::new(self.table, self.slots.read()?)?;
        let program = rows.at(index)?.borrowed()?;
        if program.options().goal != Goal::Module {
            return Err(Fault::InvalidState);
        }
        // Lending either the table or its image can signal a stop.
        // Keep both views through this last check and both realm links.
        budget.check(host)?;
        heap.link_programs(budget, registration)?;
        self.module_owner = ModuleOwner::Live(owner);
        Ok(Installed {
            program,
            programs: self,
        })
    }

    /// Establish the meaning of heap-local code indices before publishing
    /// a closure or template. Tables may share a payer and all their indices.
    pub fn link_heap<A>(&self, budget: &Budget, heap: &mut Heap<A>) -> Result<(), Fault<H::Error>>
    where
        A: HeapHost + Host<Error = H::Error>,
    {
        budget.status()?;
        heap.check_payer(budget)?;
        heap.link_programs(budget, self.registration(budget)?)
    }

    /// Read a callee or site only from the table linked at publication.
    pub fn invocation<A>(
        &self,
        budget: &Budget,
        heap: &Heap<A>,
        id: CodeId,
    ) -> Result<Program<&[u8]>, Fault<H::Error>>
    where
        A: HeapHost + Host<Error = H::Error>,
    {
        heap.check_payer(budget)?;
        heap.check_programs(self.registry(budget)?)?;
        self.borrowed(id)
    }

    /// Constructor checks also run while restoring a snapshot, under the
    /// decoder's work budget rather than the guest's. Even then, code
    /// numbers have meaning only in the registry linked to this heap.
    pub fn linked_function<A>(
        &self,
        heap: &Heap<A>,
        id: CodeId,
        function: FunctionId,
    ) -> Result<Function, Fault<H::Error>>
    where
        A: HeapHost,
    {
        heap.check_programs(self.table.owner().ok_or(Fault::InvalidState)?)?;
        self.function(id, function)
    }

    /// Read a module body and its optional load result from one storage view.
    /// A completed dynamic load does not convey any loader authority.
    pub fn module(&self, id: CodeId) -> Result<Module<'_>, Fault<H::Error>> {
        let slot = self.slot(id)?;
        let program = slot.borrowed()?;
        if program.options().goal != Goal::Module {
            return Err(Fault::InvalidState);
        }
        Ok(Module {
            program,
            result: slot.outcome(id)?.map(|load| load.result),
        })
    }

    /// A missing function is an invalid link. An incomplete image is a
    /// storage fault even if the requested record is still visible.
    pub fn function(&self, id: CodeId, function: FunctionId) -> Result<Function, Fault<H::Error>> {
        self.borrowed(id)?
            .function(function)
            .ok_or(Fault::InvalidState)
    }

    /// Script or module associated with this code. A referrer identifies
    /// guest state only. The loader must authorize the request separately.
    pub fn source_of(&self, id: CodeId) -> Result<Option<CodeId>, Fault<H::Error>> {
        let slots = self.occupied()?;
        let index = usize::try_from(id.0).map_err(|_| Fault::Overflow)?;
        let slot = slots.at(index)?;
        let goal = slot.borrowed()?.options().goal;
        slot.record.origin().resolve(id, goal, &slots)
    }

    /// Host-installed adapter frames forward the active script or module.
    /// Detached guest code instead ends the lookup with no referrer.
    pub fn is_adapter(&self, id: CodeId) -> Result<bool, Fault<H::Error>> {
        Ok(self.guest_serial(id)?.is_none())
    }

    /// Identify the exact guest program within this realm. The serial
    /// survives compaction and distinguishes eval code from its referrer.
    /// Host-installed adapters have no guest serial.
    pub fn guest_serial(&self, id: CodeId) -> Result<Option<u64>, Fault<H::Error>> {
        let slot = self.slot(id)?;
        Ok((!matches!(slot.record.origin(), Origin::Adapter)).then_some(slot.serial))
    }

    /// Resolve a defining program to the only identity a job may retain.
    pub fn script_or_module(
        &self,
        code: CodeId,
    ) -> Result<Option<ScriptOrModule>, Fault<H::Error>> {
        Ok(self.source_of(code)?.map(jillclimb_module_owner::source))
    }

    /// A queued import names a source, never detached or generated code.
    /// Admit its origin and borrow its image from the same host slot.
    pub fn referrer(&self, budget: &Budget, id: CodeId) -> Result<Referrer<'_>, Fault<H::Error>> {
        let registry = self.registry(budget)?;
        let slot = self.slot(id)?;
        let program = slot.borrowed()?;
        if !matches!(slot.record.origin(), Origin::Source) || program.options().goal == Goal::Eval {
            return Err(Fault::InvalidState);
        }
        Ok(Referrer {
            id: ReferrerId {
                registry,
                serial: slot.serial,
            },
            program,
        })
    }

    /// A completed load belongs to a specific referrer and interned
    /// name. The host must still authorize the retained target.
    pub fn loaded(
        &self,
        host: &H,
        budget: &mut Budget,
        referrer: CodeId,
        name: impl Into<ModuleName>,
    ) -> Result<Option<Load>, Fault<H::Error>> {
        let slots = self.search_slots(budget)?;
        Origin::require_source(referrer, &slots)?;
        let found = History::find(&slots, referrer, name.into(), || {
            budget.charge(host, Resource::Fuel, 1)
        })?;
        let Some(index) = found else {
            return Ok(None);
        };
        let slot = slots.at(index)?;
        let code = CodeId(u32::try_from(index).map_err(|_| Fault::Overflow)?);
        slot.outcome(code)
    }

    /// A successful completion job must name the exact namespace of
    /// one evaluated dynamic module.
    pub fn owns_namespace(
        &self,
        code: CodeId,
        namespace: ObjectId,
    ) -> Result<bool, Fault<H::Error>> {
        let slot = self.slot(code)?;
        Ok(matches!(slot.outcome(code)?, Some(load) if load.result == Ok(namespace)))
    }

    /// Associate one new root with its namespace or evaluation exception.
    /// No host key, capability or failure to link is stored.
    pub fn record_load(
        &mut self,
        host: &H,
        budget: &mut Budget,
        code: CodeId,
        referrer: CodeId,
        name: impl Into<ModuleName>,
        result: Result<ObjectId, Value>,
    ) -> Result<(), Fault<H::Error>> {
        let name = name.into();
        if code.0 >= self.table.count() || self.loaded(host, budget, referrer, name)?.is_some() {
            return Err(Fault::InvalidState);
        }
        let index = usize::try_from(code.0).map_err(|_| Fault::Overflow)?;
        let rows = self.slots.write_funded(host, budget)?;
        let slot = ProgramSlot::edit(rows, index, self.table.owner())?;
        if !matches!(slot.record, Recorded::Bare(_)) {
            return Err(Fault::InvalidState);
        }
        let history = History {
            referrer,
            name,
            result,
        };
        history.check_root(code, slot.record.origin(), slot.borrowed()?.options().goal)?;
        budget.charge(host, Resource::Fuel, 1)?;
        slot.record = Recorded::Local(history);
        Ok(())
    }

    pub fn shared(&self, code: CodeId) -> Result<Option<Shared<'_>>, Fault<H::Error>> {
        Ok(match &self.slot(code)?.record {
            Recorded::Shared(record) => Some(Shared { code, record }),
            Recorded::Local(_) | Recorded::Bare(_) => None,
        })
    }

    /// Reuse requires both the granted identity and the entire verified
    /// program, including its source, version and compilation options.
    pub fn matching_module<B>(
        &self,
        host: &H,
        budget: &mut Budget,
        identity: ModuleIdentity,
        target: &Program<B>,
    ) -> Result<Option<Shared<'_>>, Fault<H::Error>>
    where
        B: AsRef<[u8]>,
    {
        let slots = self.search_slots(budget)?;
        let found =
            SharedRecord::find(&slots, identity, || budget.charge(host, Resource::Fuel, 1))?;
        let Some((index, record)) = found else {
            return Ok(None);
        };
        let code = CodeId(u32::try_from(index).map_err(|_| Fault::Overflow)?);
        target.admit(host, budget)?;
        let current = target.borrowed().ok_or(Fault::Capacity)?;
        let slot = slots.at(index)?;
        if !slot.borrowed()?.identical(host, budget, &current)? {
            return Err(Fault::InvalidState);
        }
        Ok(Some(Shared { code, record }))
    }

    pub fn share(
        &mut self,
        host: &H,
        budget: &mut Budget,
        code: CodeId,
        identity: ModuleIdentity,
        namespace: ObjectId,
    ) -> Result<(), Fault<H::Error>> {
        if self.borrowed(code)?.options().goal != Goal::Module
            || SharedRecord::find(&self.search_slots(budget)?, identity, || {
                budget.charge(host, Resource::Fuel, 1)
            })?
            .is_some()
        {
            return Err(Fault::InvalidState);
        }
        let index = usize::try_from(code.0).map_err(|_| Fault::Overflow)?;
        let rows = self.slots.write_funded(host, budget)?;
        let slot = ProgramSlot::edit(rows, index, self.table.owner())?;
        if !matches!(slot.record, Recorded::Bare(Origin::Source)) {
            return Err(Fault::InvalidState);
        }
        budget.check(host)?;
        slot.record = Recorded::Shared(SharedRecord {
            identity,
            namespace,
            completion: None,
        });
        Ok(())
    }

    pub fn registry(&self, budget: &Budget) -> Result<Registry, Fault<H::Error>> {
        self.registry_ref(budget).copied()
    }

    pub fn registry_ref(&self, budget: &Budget) -> Result<&Registry, Fault<H::Error>> {
        Ok(self.registration(budget)?.registry())
    }

    fn check_payer<E>(&self, budget: &Budget) -> Result<(), Fault<E>> {
        match self.table {
            Table::Retained(registration, _) => registration.payer().check(budget)?,
            Table::Empty | Table::Parked(..) => {}
            Table::Interrupted => return Err(Fault::InvalidState),
        }
        self.slots.check_payer(budget)
    }

    fn registration(&self, budget: &Budget) -> Result<&Registration, Fault<H::Error>> {
        self.check_payer(budget)?;
        match &self.table {
            Table::Retained(registration, _) => Ok(registration),
            Table::Empty | Table::Interrupted | Table::Parked(..) => Err(Fault::InvalidState),
        }
    }

    /// A registry identifies the table. Only its live payer can publish a
    /// completion, after both the traversal and program slots are borrowed.
    pub fn evaluated(
        &mut self,
        host: &H,
        budget: &mut Budget,
        registry: Registry,
        code: CodeId,
        result: Result<(), Value>,
    ) -> Result<(), Fault<H::Error>> {
        self.check_payer(budget)?;
        if self.table.owner() != Some(registry) || code.0 >= self.table.count() {
            return Err(Fault::InvalidState);
        }
        let index = usize::try_from(code.0).map_err(|_| Fault::Overflow)?;
        let rows = self.slots.write_funded(host, budget)?;
        let slot = ProgramSlot::edit(rows, index, self.table.owner())?;
        budget.check(host)?;
        if let Recorded::Shared(shared) = &mut slot.record {
            if shared.completion.is_some() {
                return Err(Fault::InvalidState);
            }
            shared.completion = Some(result);
        }
        Ok(())
    }

    /// The default `HostGetImportMetaProperties` and `HostFinalizeImportMeta`
    /// supply no properties or authority. Only this retained module can
    /// publish its identity, after successful allocation in its realm.
    pub async fn import_meta(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        id: CodeId,
    ) -> Result<ObjectId, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if id.0 >= self.table.count() {
            return Err(Fault::InvalidState);
        }
        let index = usize::try_from(id.0).map_err(|_| Fault::Overflow)?;
        self.check_payer(budget)?;
        let rows = self.slots.write_funded(host, budget)?;
        let slot = ProgramSlot::edit(rows, index, self.table.owner())?;
        if slot.code.options().goal != Goal::Module {
            return Err(Fault::InvalidState);
        }
        budget.check(host)?;
        match &self.module_owner {
            ModuleOwner::Empty if slot.position.meta().is_none() => {}
            ModuleOwner::Live(owner) => {
                heap.check_module_heap(*owner)?;
                if let Some(object) = slot.position.meta() {
                    return Ok(object);
                }
            }
            ModuleOwner::Empty | ModuleOwner::Restored => return Err(Fault::InvalidState),
        }
        let Table::Retained(registration, _) = &self.table else {
            return Err(Fault::InvalidState);
        };
        let (owner, object) = pin!(heap.create_import_meta(host, budget, registration)).await?;
        self.module_owner = ModuleOwner::Live(owner);
        slot.position.cache(object)?;
        Ok(object)
    }

    /// Retain once, when a program first needs to outlive this evaluation.
    /// The code and its table entry commit together after all host operations.
    pub async fn retain<B>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        program: &Program<B>,
    ) -> Result<CodeId, Fault<H::Error>>
    where
        B: AsRef<[u8]> + Sync,
    {
        if program.options().goal == Goal::Eval {
            return Err(Fault::InvalidState);
        }
        self.check_payer(budget)?;
        let count = usize::from(program.options().goal == Goal::Module);
        // Reject the module limit before paying for a duplicate. Insertion
        // commits both charges after the last fallible storage operation.
        budget.check_charge(host, Resource::Modules, count)?;
        let image = pin!(program.duplicate(host, budget)).await?;
        pin!(self.insert(host, image, Origin::Source)).await
    }

    /// Only the host installation path may designate a trusted adapter.
    /// Ordinary executions of the same bytecode still get a fresh source.
    pub async fn retain_adapter<B>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        source: AdapterSource<'_, B>,
    ) -> Result<AdapterId, Fault<H::Error>>
    where
        B: AsRef<[u8]> + Sync,
    {
        source.0.admit(host, budget)?;
        self.check_payer(budget)?;
        let image = pin!(source.0.duplicate(host, budget)).await?;
        let id = pin!(self.insert(host, image, Origin::Adapter)).await?;
        Ok(AdapterId(id))
    }

    /// Accept owned code and its exact live charge from compilation in this
    /// realm. A failed or cancelled transfer releases both.
    pub fn adopt(
        &mut self,
        host: &H,
        image: ReservedProgram<'_, H::BytecodeBuffer>,
    ) -> impl Future<Output = Result<CodeId, Fault<H::Error>>> {
        self.adopt_from(host, image, None)
    }

    /// Dynamic functions and eval inherit the defining execution context's
    /// script or module. Flatten nested generation into a single backward link.
    pub async fn adopt_from(
        &mut self,
        host: &H,
        mut image: ReservedProgram<'_, H::BytecodeBuffer>,
        caller: Option<CodeId>,
    ) -> Result<CodeId, Fault<H::Error>> {
        self.admit_image(host, &mut image)?;
        let mut origin = Origin::Detached;
        if let Some(caller) = caller {
            if image.program().options().goal != Goal::Eval {
                return Err(Fault::InvalidState);
            }
            if let Some(source) = self.source_of(caller)? {
                origin = Origin::Inherited(source);
            }
        }
        pin!(self.insert(host, image, origin)).await
    }

    fn admit_image(
        &self,
        host: &H,
        image: &mut ReservedProgram<'_, H::BytecodeBuffer>,
    ) -> Result<(), Fault<H::Error>> {
        let (code, budget) = image.access();
        self.check_payer(budget)?;
        code.admit(host, budget)
    }

    async fn insert(
        &mut self,
        host: &H,
        mut image: ReservedProgram<'_, H::BytecodeBuffer>,
        origin: Origin,
    ) -> Result<CodeId, Fault<H::Error>> {
        let (code, budget) = image.access();
        let module = usize::from(code.options().goal == Goal::Module);
        let mut modules = budget.reserve(host, live::Modules, module)?;
        let id = CodeId(self.table.count());
        let count =
            id.0.checked_add(1)
                .and_then(NonZeroU32::new)
                .ok_or(Fault::Overflow)?;
        // Issue only after suspension. A failed move must not grant
        // module authority or publish a half-initialized identity.
        let issued = self.issued.checked_add(1).ok_or(Fault::Overflow)?;
        let prior = self.table;
        let assign = |payer| {
            let table = if matches!(origin, Origin::Parked(_)) {
                let owner = match prior {
                    Table::Empty => Registry::issue().ok_or(Fault::Overflow)?,
                    Table::Parked(owner, _) => owner,
                    Table::Retained(..) | Table::Interrupted => return Err(Fault::InvalidState),
                };
                Table::Parked(owner, count)
            } else {
                prior.extend(count, payer)?
            };
            let position = Assigned::new(id, table.owner().ok_or(Fault::InvalidState)?, None)?;
            Ok::<_, Fault<H::Error>>((table, position))
        };
        let size = usize::try_from(count.get()).map_err(|_| Fault::Overflow)?;
        let index = usize::try_from(id.0).map_err(|_| Fault::Overflow)?;
        if size <= self.slots.capacity() {
            let payer = self.slots.payer().ok_or(Fault::InvalidState)?;
            let rows = self.slots.write_funded(host, &mut modules)?;
            let target = rows.get_mut(index).ok_or(Fault::Capacity)?;
            if target.0.is_some() {
                return Err(Fault::InvalidState);
            }
            modules.charge_fuel(host, 1).await?;
            let (table, position) = assign(payer)?;
            modules.keep();
            *target = ProgramSlot::new(position, image.keep(), origin, self.issued);
            self.issued = issued;
            self.table = table;
            return Ok(id);
        }
        let bound = usize::try_from(u32::MAX).map_err(|_| Fault::Overflow)?;
        let capacity = modules.growth::<ProgramSlot<H::BytecodeBuffer>, _>(
            self.slots.capacity(),
            size,
            bound,
        )?;
        modules.charge_fuel(host, capacity).await?;
        let (slots, mut memory) = pin!(Metered::reserve(host, &mut modules, capacity, || host
            .program_buffer(capacity)))
        .await?;
        let previous = mem::replace(&mut self.slots, slots);
        let mut replacement = Replacement {
            next: &mut self.slots,
            previous: Some(previous),
        };
        let payer = replacement.next.payer().ok_or(Fault::InvalidState)?;
        let buffer = replacement.next.write_funded(host, &mut memory)?;
        let (prefix, tail) = buffer.split_at_mut_checked(index).ok_or(Fault::Capacity)?;
        let (last, spare) = tail.split_first_mut().ok_or(Fault::Capacity)?;
        for slot in spare {
            memory.check(host)?;
            *slot = ProgramSlot::default();
        }
        let (table, position) = assign(payer)?;
        *last = ProgramSlot::default();
        let previous = replacement.previous.as_mut().ok_or(Fault::InvalidState)?;
        if previous.capacity() != 0 {
            Transfer {
                source: previous.write_funded(host, &mut memory)?,
                target: prefix,
                registry: self.table.owner(),
                moved: 0,
            }
            .commit(host, &mut memory)?;
        } else {
            memory.check(host)?;
        }
        memory.keep();
        let mut retired = replacement.previous.take();
        // A parked image needs a ticket returned by push. If retirement
        // unwinds, preserve its parent with the larger funded bank.
        if matches!(table, Table::Parked(..)) {
            drop(retired.take());
            // The parent bank's destructor may cancel the task. The new
            // bank already funds the parent, but the child is still private.
            if index != 0 {
                modules.check(host)?;
            }
        }
        // A retained table is snapshot-visible. Its count must agree with
        // the new capacity and funded image even if a host destructor unwinds.
        modules.keep();
        *last = ProgramSlot::new(position, image.keep(), origin, self.issued);
        self.issued = issued;
        self.table = table;
        drop(retired);
        Ok(id)
    }

    fn slot(&self, id: CodeId) -> Result<&ProgramRow<H::BytecodeBuffer>, Fault<H::Error>> {
        let index = usize::try_from(id.0).map_err(|_| Fault::Overflow)?;
        self.occupied()?.at(index)
    }

    /// Searches return table-local identities and debit the table's payer.
    /// Registration uses the same search before publishing either record.
    fn search_slots(
        &self,
        budget: &Budget,
    ) -> Result<Rows<'_, H::BytecodeBuffer>, Fault<H::Error>> {
        self.check_payer(budget)?;
        self.occupied()
    }

    fn occupied(&self) -> Result<Rows<'_, H::BytecodeBuffer>, Fault<H::Error>> {
        Rows::new(self.table, self.slots.read()?)
    }

    /// Link all restored identities to the checked heap before serving a
    /// cache hit or allocating another module's object.
    pub fn link_meta<R>(
        &mut self,
        budget: &Budget,
        input: &mut Decoder<'_, H, R>,
        heap: Option<&mut Heap<H>>,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        H: HeapHost,
        R: Reader,
    {
        // Independent decoders can restore identical local object indices.
        match self.module_owner {
            ModuleOwner::Empty => {
                if let (Some(_), Some(heap)) = (self.table.owner(), heap) {
                    let registration = self.registration(budget)?;
                    heap.check_payer(budget)?;
                    budget.status()?;
                    // The scope pass verifies this count before publishing the
                    // restored realm, even if no module evaluated import.meta.
                    let owner = if input.expected(Resource::Modules) == 0 {
                        ModuleOwner::Empty
                    } else {
                        ModuleOwner::Live(heap.module_heap(budget)?)
                    };
                    heap.link_programs(budget, registration)
                        .map_err(SnapshotError::link)?;
                    self.module_owner = owner;
                }
                return Ok(());
            }
            ModuleOwner::Live(_) => return Err(SnapshotError::Invalid),
            ModuleOwner::Restored => {}
        }
        let heap = heap.ok_or(SnapshotError::Invalid)?;
        let registration = self.registration(budget)?;
        heap.check_payer(budget)?;
        budget.status()?;
        let slots = self.occupied()?;
        for index in 0..slots.prefix.len() {
            input.check()?;
            slots.at(index)?;
        }
        let modules = slots
            .prefix
            .iter()
            .rev()
            .map(|slot| slot.0.as_ref()?.position.meta());
        self.module_owner =
            ModuleOwner::Live(heap.link_import_meta(budget, input, registration, modules)?);
        Ok(())
    }

    /// Verify forward links to restored heap objects before publication.
    pub fn check_loads<R>(
        &self,
        input: &mut Decoder<'_, H, R>,
        valid: impl Fn(Option<StringId>, Load) -> Result<bool, Fault<H::Error>>,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        if input.expected(Resource::Modules) == 0 {
            return Ok(());
        }
        let slots = self.occupied()?;
        for index in 0..slots.prefix.len() {
            input.check()?;
            let slot = slots.at(index)?;
            if let Recorded::Shared(shared) = slot.record {
                let code = CodeId(u32::try_from(index).map_err(|_| SnapshotError::Invalid)?);
                SnapshotError::require_link(valid(
                    None,
                    Load {
                        code,
                        result: Ok(shared.namespace),
                    },
                ))?;
                if let Some(Err(reason)) = shared.completion {
                    SnapshotError::require_link(valid(
                        None,
                        Load {
                            code,
                            result: Err(reason),
                        },
                    ))?;
                }
            }
            if let Recorded::Local(history) = slot.record {
                let code = CodeId(u32::try_from(index).map_err(|_| SnapshotError::Invalid)?);
                Origin::require_source(history.referrer, &slots).map_err(SnapshotError::link)?;
                let load = slot
                    .outcome(code)
                    .map_err(SnapshotError::link)?
                    .ok_or(SnapshotError::Invalid)?;
                SnapshotError::require_link(valid(Some(history.name.specifier), load))?;
                if let Some(t) = history.name.module_type {
                    SnapshotError::require_link(valid(Some(t), load))?;
                }
            }
        }
        Ok(())
    }

    /// Save in ID order, including capacity so subsequent growth has the
    /// same cost. Spare slots never contribute executable data.
    pub fn write_snapshot<W>(
        &self,
        encoder: &mut Encoder<'_, H, W>,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        W: Writer,
    {
        if matches!(self.table, Table::Interrupted) {
            return Err(SnapshotError::Invalid);
        }
        self.check_payer(encoder.budget())?;
        encoder.begin("programs")?;
        encoder.named_u32("count", self.table.count())?;
        encoder.named_u32(
            "capacity",
            u32::try_from(self.slots.capacity()).map_err(|_| Fault::Overflow)?,
        )?;
        let slots = self.occupied()?;
        for index in 0..slots.prefix.len() {
            let slot = slots.at(index)?;
            let program = &slot.code;
            encoder.begin("saved_program")?;
            match slot.record.origin() {
                Origin::Source => encoder.named_u8("origin", Origin::SOURCE)?,
                Origin::Detached => encoder.named_u8("origin", Origin::DETACHED)?,
                Origin::Adapter => encoder.named_u8("origin", Origin::ADAPTER)?,
                Origin::Parked(_) => return Err(Fault::InvalidState.into()),
                Origin::Inherited(source) => {
                    encoder.named_u8("origin", Origin::INHERITED)?;
                    encoder.named_u32("inherited_from", source.0)?;
                }
            }
            program.write_snapshot(encoder)?;
            if program.options().goal == Goal::Module {
                encoder.named_flag("has_import_meta", slot.position.meta().is_some())?;
                if let Some(meta) = slot.position.meta() {
                    encoder.named_u32("import_meta_id", meta.index())?;
                }
                encoder.named_u8(
                    "load_kind",
                    match slot.record {
                        Recorded::Bare(_) => 0,
                        Recorded::Local(history) if history.name.module_type.is_some() => 2,
                        Recorded::Local(_) => 1,
                        Recorded::Shared(_) => 3,
                    },
                )?;
                if let Recorded::Shared(shared) = slot.record {
                    encoder.named_u64("shared_identity", shared.identity.0)?;
                    encoder.named_u32("namespace_id", shared.namespace.index())?;
                    match shared.completion {
                        None => encoder.named_u8("completion", 0)?,
                        Some(Ok(())) => encoder.named_u8("completion", 1)?,
                        Some(Err(reason)) => {
                            encoder.named_u8("completion", 2)?;
                            encoder.named_value("rejection", reason)?;
                        }
                    }
                }
                if let Recorded::Local(history) = slot.record {
                    encoder.named_u32("referrer", history.referrer.0)?;
                    encoder.named_u32("specifier", history.name.specifier.index())?;
                    if let Some(t) = history.name.module_type {
                        encoder.named_u32("module_type", t.index())?;
                    }
                    encoder.named_flag("resolved", history.result.is_ok())?;
                    match history.result {
                        Ok(namespace) => encoder.named_u32("namespace_id", namespace.index())?,
                        Err(reason) => encoder.named_value("rejection", reason)?,
                    }
                }
            }
            encoder.end()?;
        }
        encoder.end()
    }

    /// Restore into private storage. The enclosing guard also owns every
    /// previously verified image if a later one fails or suspends.
    pub async fn read_snapshot<R>(
        host: &H,
        budget: &mut Budget,
        decoder: &mut Decoder<'_, H, R>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let mut expected = decoder.expected(Resource::Modules);
        decoder.begin("programs")?;
        let count = decoder.named_u32("count")?;
        let size = usize::try_from(count).map_err(|_| SnapshotError::Invalid)?;
        let capacity =
            usize::try_from(decoder.named_u32("capacity")?).map_err(|_| SnapshotError::Invalid)?;
        if expected > size {
            return Err(SnapshotRecordError::Usage(Resource::Modules).into());
        }
        // Budget::growth can halve the spare slots (e.g. 3 → 5 instead of 6).
        // Collection can reduce the count without releasing a nonempty buffer.
        if capacity < size
            || (size == 0 && capacity != 0)
            || (decoder.legacy_gc() && capacity > size && capacity.div_ceil(2) >= size)
        {
            return Err(SnapshotError::Invalid);
        }
        if capacity == 0 {
            budget.check(host)?;
            decoder.end()?;
            return Ok(Self::new());
        }
        decoder.require_remaining(
            size.checked_mul(size_of::<u32>())
                .ok_or(SnapshotError::Invalid)?,
        )?;
        // The two v35 writers used different slots. Only the first program
        // identifies the writer, and neither allocation may precede preflight.
        let (mut origin, mut header) = Origin::read_header(decoder)?;
        header.require_table::<
            PreviousSlot<H::BytecodeBuffer>,
            Option<ProgramRow<H::BytecodeBuffer, ()>>,
            ProgramSlot<H::BytecodeBuffer>,
        >(budget, capacity)?;
        let mut modules = budget.reserve(host, live::Modules, expected)?;
        let (mut slots, mut memory) = pin!(Metered::reserve(host, &mut modules, capacity, || host
            .program_buffer(capacity)))
        .await?;
        let table = match NonZeroU32::new(count) {
            Some(count) => Table::Empty.extend(count, slots.payer().ok_or(Fault::InvalidState)?)?,
            None => Table::Empty,
        };
        let registry = table.owner();
        let buffer = slots.write_funded(host, &mut memory)?;
        let (occupied, spare) = buffer.split_at_mut_checked(size).ok_or(Fault::Capacity)?;
        for slot in spare {
            memory.check(host)?;
            *slot = ProgramSlot::default();
        }
        let mut module_owner = ModuleOwner::Empty;
        for index in 0..size {
            let (prior, rest) = occupied
                .split_at_mut_checked(index)
                .ok_or(Fault::Capacity)?;
            let slot = rest.first_mut().ok_or(Fault::Capacity)?;
            let prior = Rows {
                prefix: prior,
                registry,
            };
            let source = if matches!(origin, Origin::Adapter) {
                SnapshotOrigin::HostAdapter
            } else {
                SnapshotOrigin::Guest
            };
            let restored = pin!(Program::read_body(host, &mut memory, source, header)).await?;
            let id = CodeId(u32::try_from(index).map_err(|_| SnapshotRecordError::Size)?);
            let goal = restored.program().options().goal;
            origin
                .resolve(id, goal, &prior)
                .map_err(SnapshotError::link)?;
            if index == 0
                && decoder.legacy_adapter_origin()
                && goal == Goal::Script
                && matches!(origin, Origin::Source)
            {
                reject_untagged_bridge(
                    decoder,
                    &restored.program().borrowed().ok_or(Fault::Capacity)?,
                )?;
            }
            let module = goal == Goal::Module;
            let meta = if module && decoder.named_flag("has_import_meta")? {
                module_owner = ModuleOwner::Restored;
                Some(ObjectId::new(decoder.named_u32("import_meta_id")?))
            } else {
                None
            };
            let record = if module {
                expected = expected
                    .checked_sub(1)
                    .ok_or(SnapshotRecordError::Usage(Resource::Modules))?;
                match decoder.named_u8("load_kind")? {
                    0 => Recorded::Bare(origin),
                    tag @ (1 | 2) => {
                        Recorded::Local(History::read(decoder, id, origin, &prior, tag == 2)?)
                    }
                    3 => {
                        let identity = ModuleIdentity(decoder.named_u64("shared_identity")?);
                        if !matches!(origin, Origin::Source) {
                            return Err(SnapshotError::Invalid);
                        }
                        let namespace = ObjectId::new(decoder.named_u32("namespace_id")?);
                        let completion = match decoder.named_u8("completion")? {
                            0 => None,
                            1 => Some(Ok(())),
                            2 => Some(Err(decoder.named_value("rejection")?)),
                            _ => return Err(SnapshotError::Invalid),
                        };
                        Recorded::Shared(SharedRecord {
                            identity,
                            namespace,
                            completion,
                        })
                    }
                    _ => return Err(SnapshotRecordError::Flag.into()),
                }
            } else {
                Recorded::Bare(origin)
            };
            decoder.end()?;
            let code = restored.keep();
            memory.reclaim_storage(code.byte_len())?;
            *slot = ProgramSlot(Some(ProgramRow {
                code,
                serial: u64::from(id.0),
                record,
                position: Position::Ready(
                    Assigned::new(id, registry.ok_or(Fault::InvalidState)?, meta)
                        .map_err(SnapshotError::link)?,
                ),
            }));
            if rest.len() == 1 {
                break;
            }
            (origin, header) = Origin::read_header(decoder)?;
        }
        decoder.end()?;
        if expected != 0 {
            return Err(SnapshotRecordError::Usage(Resource::Modules).into());
        }
        if decoder.expected(Resource::Modules) > 1 {
            ProgramSlot::check_unique(occupied, decoder, registry, |slot| {
                slot.position.meta().map(|id| u128::from(id.index()))
            })?;
            ProgramSlot::check_unique(occupied, decoder, registry, |slot| slot.record.load_key())?;
        }
        memory.check(host)?;
        memory.keep();
        modules.keep();
        Ok(Self {
            slots,
            table,
            issued: u64::from(count),
            module_owner,
        })
    }
}

impl<H: ProgramHost> Default for Programs<H> {
    fn default() -> Self {
        Self::new()
    }
}

// A script already needs a public registry to link its heap and closures.
// Publish it with the count, only after the first row commits.
#[derive(Clone, Copy)]
enum Table {
    Empty,
    Interrupted,
    Parked(Registry, NonZeroU32),
    Retained(Registration, u32),
}

impl Table {
    fn extend<E>(self, count: NonZeroU32, payer: Account) -> Result<Self, Fault<E>> {
        let owner = match self {
            Self::Retained(owner, _) => owner,
            Self::Empty => Registration::issue(payer).ok_or(Fault::Overflow)?,
            Self::Interrupted | Self::Parked(..) => return Err(Fault::InvalidState),
        };
        Ok(Self::Retained(owner, count.get()))
    }

    const fn owner(self) -> Option<Registry> {
        match self {
            Self::Empty | Self::Interrupted => None,
            Self::Parked(owner, _) => Some(owner),
            Self::Retained(owner, _) => Some(*owner.registry()),
        }
    }

    const fn count(self) -> u32 {
        match self {
            Self::Empty | Self::Interrupted => 0,
            Self::Parked(_, n) => n.get(),
            Self::Retained(_, n) => n,
        }
    }
}

/// A loader may inspect a retained source with its issued identity.
pub struct Referrer<'a> {
    id: ReferrerId,
    program: Program<&'a [u8]>,
}

impl<'a> Referrer<'a> {
    pub const fn into_parts(self) -> (ReferrerId, Program<&'a [u8]>) {
        (self.id, self.program)
    }
}

/// Process-local identity of guest data. Restore issues a fresh registry.
/// This authenticates no source and grants no loading authority.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct ReferrerId {
    registry: Registry,
    serial: u64,
}

impl fmt::Debug for ReferrerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ReferrerId { .. }")
    }
}

/// The admitted image and registry used to capture its declarations.
pub struct Installed<'a, H: ProgramHost> {
    program: Program<&'a [u8]>,
    programs: &'a Programs<H>,
}

impl<'a, H: ProgramHost> Installed<'a, H> {
    pub const fn program(&self) -> &Program<&'a [u8]> {
        &self.program
    }

    pub const fn programs(&self) -> &Programs<H> {
        self.programs
    }
}

// Program slots retain only their compact, snapshot-stable object index.
// All of them must point into one heap, including after restore.
enum ModuleOwner {
    Empty,
    Restored,
    Live(ModuleHeap),
}

/// Unpublished dynamic programs waiting for a guest callback. This stack
/// belongs to one evaluation. Its entries cannot be addressed by closures
/// or included in a realm snapshot.
pub struct Pending<H: ProgramHost> {
    images: Programs<H>,
    top: Option<Stamp>,
}

impl<H: ProgramHost> Pending<H> {
    pub const fn new() -> Self {
        Self {
            images: Programs::new(),
            top: None,
        }
    }

    pub const fn is_empty(&self) -> bool {
        self.top.is_none()
    }

    pub async fn push(
        &mut self,
        host: &H,
        mut image: ReservedProgram<'_, H::BytecodeBuffer>,
    ) -> Result<PendingId, Fault<H::Error>> {
        if image.program().options().goal != Goal::Eval {
            return Err(Fault::InvalidState);
        }
        let current = CALLBACKS.issue().ok_or(Fault::Overflow)?;
        self.images.admit_image(host, &mut image)?;
        pin!(
            self.images
                .insert(host, image, Origin::Parked(current.stamp()))
        )
        .await?;
        let parent = self.top.replace(current.stamp());
        Ok(PendingId { current, parent })
    }

    /// Transfer the parked image into a fresh reservation on the same
    /// meter. The caller cannot mix in a preexisting charge.
    pub fn pop<'a>(
        &mut self,
        host: &H,
        budget: &'a mut Budget,
        id: PendingId,
    ) -> Result<ReservedProgram<'a, H::BytecodeBuffer>, Fault<H::Error>> {
        let top = self.top.ok_or(Fault::InvalidState)?;
        if !id.current.matches(&CALLBACKS, top) {
            return Err(Fault::InvalidState);
        }
        let images = &mut self.images;
        images.slots.check_payer(budget)?;
        let mut memory = budget.reserve(host, live::MemoryBytes, 0)?;
        let Table::Parked(owner, count) = images.table else {
            return Err(Fault::InvalidState);
        };
        let count = count.get().checked_sub(1).ok_or(Fault::InvalidState)?;
        let index = usize::try_from(count).map_err(|_| Fault::Overflow)?;
        let buffer = images.slots.write_funded(host, &mut memory)?;
        let retiring = if count == 0 { size_of_val(buffer) } else { 0 };
        let slot = buffer.get_mut(index).ok_or(Fault::Capacity)?;
        // A host can reorder whole opaque slots without changing the slice length.
        let row = slot.row(index, Some(owner))?;
        let Recorded::Bare(Origin::Parked(stamp)) = row.record else {
            return Err(Fault::InvalidState);
        };
        if !id.current.matches(&CALLBACKS, stamp) {
            return Err(Fault::InvalidState);
        }
        let program = &row.code;
        memory.charge(host, Resource::Fuel, 1)?;
        // Take both charges together before removing the last image. A
        // refusal must leave the ticket live; an unwind refunds both.
        let bytes = program
            .byte_len()
            .checked_add(retiring)
            .ok_or(Fault::Overflow)?;
        memory.reclaim_storage(bytes)?;
        let code = slot.0.take().ok_or(Fault::InvalidState)?.code;
        images.table = NonZeroU32::new(count).map_or(Table::Empty, |n| Table::Parked(owner, n));
        self.top = id.parent;
        if count == 0 {
            drop(mem::replace(&mut images.slots, Metered::empty()));
            memory.shrink(retiring)?;
            memory.check(host)?;
        }
        code.with_reservation(memory).map_err(Fault::widen)
    }
}

impl<H: ProgramHost> Default for Pending<H> {
    fn default() -> Self {
        Self::new()
    }
}

/// A callback can outlive the slot it used. Keep the original parent
/// with the callback rather than charging every published program for it.
#[derive(Clone, Copy)]
pub struct PendingId {
    current: Identity,
    parent: Option<Stamp>,
}

impl PartialEq for PendingId {
    fn eq(&self, other: &Self) -> bool {
        self.current == other.current
    }
}

impl Eq for PendingId {}

impl core::fmt::Debug for PendingId {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("PendingId { .. }")
    }
}

/// Host code that can run without a module instance or an eval caller.
/// The host still decides whether this script is trusted to forward callers.
pub struct AdapterSource<'a, B>(&'a Program<B>);

impl<'a, B: AsRef<[u8]>> AdapterSource<'a, B> {
    pub const fn new(program: &'a Program<B>) -> Option<Self> {
        match program.options().goal {
            Goal::Script => Some(Self(program)),
            Goal::Module | Goal::Eval => None,
        }
    }
}

/// A retained adapter script ready for installation.
#[derive(Clone, Copy)]
pub struct AdapterId(CodeId);

impl AdapterId {
    pub const fn code(self) -> CodeId {
        self.0
    }
}

/// Guest outcome of one retained module. No loader identity is
/// retained. A resolution for the same name must match this program.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Load {
    code: CodeId,
    result: Result<ObjectId, Value>,
}

impl Load {
    pub const fn code(&self) -> CodeId {
        self.code
    }

    pub const fn result(&self) -> Result<ObjectId, Value> {
        self.result
    }
}

/// A shared cache entry paired with its actual retained code. The outcome
/// cannot be relabeled before checking dependency grants for that code.
pub struct Shared<'a> {
    code: CodeId,
    record: &'a SharedRecord,
}

impl Shared<'_> {
    pub const fn code(&self) -> CodeId {
        self.code
    }

    pub const fn identity(&self) -> ModuleIdentity {
        self.record.identity
    }

    pub const fn namespace(&self) -> ObjectId {
        self.record.namespace
    }

    pub fn outcome(self) -> Option<Load> {
        Some(Load {
            code: self.code,
            result: self.record.completion?.map(|()| self.record.namespace),
        })
    }
}

/// One view of the immutable code and the dynamic load recorded for it.
pub struct Module<'a> {
    pub program: Program<&'a [u8]>,
    pub result: Option<Result<ObjectId, Value>>,
}

/// The owned program is private so the host can initialize empty slots
/// without being able to construct an executable from unverified data.
pub struct ProgramSlot<B>(Option<ProgramRow<B>>);

impl<B> ProgramSlot<B> {
    const fn new(position: Assigned, code: Program<B>, origin: Origin, serial: u64) -> Self {
        Self(Some(ProgramRow {
            code,
            serial,
            record: Recorded::Bare(origin),
            position: Position::Ready(position),
        }))
    }

    // Check the position on the actual host view being lent. The host can
    // reorder opaque slots between borrows without changing either extent.
    fn row<E>(&self, index: usize, registry: Option<Registry>) -> Result<&ProgramRow<B>, Fault<E>> {
        let row = self.0.as_ref().ok_or(Fault::InvalidState)?;
        let Position::Ready(Assigned { id, owner, .. }) = row.position else {
            return Err(Fault::InvalidState);
        };
        let owned = registry.is_some_and(|table| table.owns(owner));
        if !owned || usize::try_from(!id.get()).ok() != Some(index) {
            return Err(Fault::InvalidState);
        }
        Ok(row)
    }

    fn edit<E>(
        slots: &mut [Self],
        index: usize,
        registry: Option<Registry>,
    ) -> Result<&mut ProgramRow<B>, Fault<E>> {
        let slot = slots.get_mut(index).ok_or(Fault::Capacity)?;
        slot.row(index, registry)?;
        slot.0.as_mut().ok_or(Fault::InvalidState)
    }

    /// A digital search tree visits at most one prior slot per key bit.
    /// Its links are private to each pass; code IDs and wire order never move.
    fn check_unique<H, R>(
        slots: &mut [Self],
        input: &mut Decoder<'_, H, R>,
        registry: Option<Registry>,
        key: impl Fn(&ProgramRow<B>) -> Option<u128>,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        let mut root = None;
        'insert: for index in 0..slots.len() {
            input.check()?;
            let slot = Self::edit(slots, index, registry)?;
            let Some(value) = key(slot) else { continue };
            slot.position = Position::Branch {
                children: [NO_CHILD; 2],
                meta: slot.position.packed(),
            };
            let Some(mut at) = root else {
                root = Some(index);
                continue;
            };
            let mut path = value;
            for _ in 0..=u128::BITS {
                input.check()?;
                let node = slots
                    .get_mut(at)
                    .ok_or(Fault::Capacity)?
                    .0
                    .as_mut()
                    .ok_or(Fault::InvalidState)?;
                if key(node) == Some(value) {
                    return Err(SnapshotError::Invalid);
                }
                let Position::Branch { children, .. } = &mut node.position else {
                    return Err(Fault::InvalidState.into());
                };
                let branch = children
                    .get_mut(usize::from(path & 1 != 0))
                    .ok_or(Fault::InvalidState)?;
                if *branch == NO_CHILD {
                    // The root is the only node that can live at index zero.
                    *branch = u32::try_from(index)
                        .ok()
                        .and_then(NonZeroU32::new)
                        .ok_or(SnapshotError::Invalid)?;
                    continue 'insert;
                }
                at = usize::try_from(branch.get()).map_err(|_| Fault::Overflow)?;
                path >>= 1;
            }
            return Err(SnapshotError::Invalid);
        }
        for (index, slot) in slots.iter_mut().enumerate() {
            input.check()?;
            let id = CodeId(u32::try_from(index).map_err(|_| Fault::Overflow)?);
            let row = slot.0.as_mut().ok_or(Fault::InvalidState)?;
            row.position = Position::Ready(Assigned::new(
                id,
                registry.ok_or(Fault::InvalidState)?,
                row.position.meta(),
            )?);
        }
        Ok(())
    }
}

impl<B> Default for ProgramSlot<B> {
    fn default() -> Self {
        Self(None)
    }
}

// A search cannot detach the borrowed prefix from its issuing table.
struct Rows<'a, B> {
    prefix: &'a [ProgramSlot<B>],
    registry: Option<Registry>,
}

impl<'a, B> Rows<'a, B> {
    fn new<E>(table: Table, slots: &'a [ProgramSlot<B>]) -> Result<Self, Fault<E>> {
        let count = usize::try_from(table.count()).map_err(|_| Fault::Overflow)?;
        Ok(Self {
            prefix: slots.get(..count).ok_or(Fault::Capacity)?,
            registry: table.owner(),
        })
    }

    fn at<E>(&self, index: usize) -> Result<&'a ProgramRow<B>, Fault<E>> {
        self.prefix
            .get(index)
            .ok_or(Fault::InvalidState)?
            .row(index, self.registry)
    }
}

// Before owned storage, the buffer and the verification fields lived in
// the same struct. Grouping the fields inside today's Program changes
// padding for host buffers whose alignment is smaller than a word.
#[expect(dead_code, reason = "only used to reprice saved reservations")]
struct PreviousSlot<B> {
    code: Option<PreviousProgram<B>>,
    meta: Option<ObjectId>,
    record: Recorded,
    serial: u64,
}

#[expect(dead_code, reason = "only used to reprice saved reservations")]
struct PreviousProgram<B> {
    buffer: B,
    image: PreviousImage,
    options: CompileOptions,
    highest_handler_end: Target,
}

#[expect(dead_code, reason = "only used to reprice saved reservations")]
struct PreviousImage {
    layout: Layout,
    sections: Sections,
    source: usize,
    encoding: SourceEncoding,
    constants: usize,
    functions: usize,
    module_entries: usize,
    code: usize,
    bytes: usize,
    work: usize,
}

// A source grant survives relocation, but must never authorize a reused slot.
// The early owned writers charged this layout without the additional serial.
struct ProgramRow<B, Serial = u64> {
    serial: Serial,
    code: Program<B>,
    record: Recorded,
    position: Position,
}

impl<B: AsRef<[u8]>> ProgramRow<B> {
    // Marking reads an authenticated row. Only compaction publishes the
    // relocated links, together with the row's new position.
    fn gc(&self, gc: &mut Gc<'_>) -> GcResult<(Recorded, Option<ObjectId>)> {
        let meta = self
            .position
            .meta()
            .map(|object| gc.object(object))
            .transpose()?;
        let mut record = self.record;
        match &mut record {
            Recorded::Bare(Origin::Parked(_)) => return Err(Fault::InvalidState),
            Recorded::Bare(Origin::Inherited(referrer)) => {
                referrer.0 = gc.index(Space::Program, referrer.0)?;
            }
            Recorded::Shared(shared) => {
                shared.namespace = gc.object(shared.namespace)?;
                if let Some(Err(reason)) = &mut shared.completion {
                    *reason = gc.value(*reason)?;
                }
            }
            Recorded::Local(history) => {
                history.referrer.0 = gc.index(Space::Program, history.referrer.0)?;
                history.name.specifier = gc.string(history.name.specifier)?;
                if let Some(ty) = &mut history.name.module_type {
                    *ty = gc.string(*ty)?;
                }
                match &mut history.result {
                    Ok(id) => *id = gc.object(*id)?,
                    Err(reason) => *reason = gc.value(*reason)?,
                }
            }
            Recorded::Bare(Origin::Source | Origin::Detached | Origin::Adapter) => {}
        }
        Ok((record, meta))
    }

    fn borrowed<E>(&self) -> Result<Program<&[u8]>, Fault<E>> {
        if matches!(self.record, Recorded::Bare(Origin::Parked(_))) {
            return Err(Fault::InvalidState);
        }
        self.code.borrowed().ok_or(Fault::Capacity)
    }

    fn outcome<E>(&self, code: CodeId) -> Result<Option<Load>, Fault<E>> {
        let history = match self.record {
            Recorded::Local(history) => history,
            Recorded::Shared(ref record) => return Ok(Shared { code, record }.outcome()),
            Recorded::Bare(_) => return Ok(None),
        };
        history.check_root(code, self.record.origin(), self.borrowed()?.options().goal)?;
        Ok(Some(Load {
            code,
            result: history.result,
        }))
    }
}

// Reuse restore scratch without enlarging funded program slots. A branch
// cannot serve as a live program until the uniqueness pass finishes.
enum Position {
    Ready(Assigned),
    Branch {
        children: [NonZeroU32; 2],
        meta: Option<CachedMeta>,
    },
}

impl Position {
    fn cache<E>(&mut self, object: ObjectId) -> Result<(), Fault<E>> {
        let Self::Ready(Assigned {
            meta: slot @ None, ..
        }) = self
        else {
            return Err(Fault::InvalidState);
        };
        *slot = Some(CachedMeta::new(object)?);
        Ok(())
    }

    const fn packed(&self) -> Option<CachedMeta> {
        match self {
            Self::Ready(Assigned { meta, .. }) | Self::Branch { meta, .. } => *meta,
        }
    }

    fn meta(&self) -> Option<ObjectId> {
        self.packed().map(CachedMeta::object)
    }
}

// Keep the nonzero index first, leaving the remaining twelve bytes
// available for restore's branch without making the owner optional.
#[repr(C)]
struct Assigned {
    id: NonZeroU32,
    meta: Option<CachedMeta>,
    owner: jillclimb_module_owner::RowOwner,
}

impl Assigned {
    // Both counts fit u32, so complementing a valid index leaves zero
    // available for empty metadata and the restore-only branch variant.
    fn new<E>(id: CodeId, registry: Registry, meta: Option<ObjectId>) -> Result<Self, Fault<E>> {
        let meta = if let Some(object) = meta {
            Some(CachedMeta::new(object)?)
        } else {
            None
        };
        Ok(Self {
            id: NonZeroU32::new(!id.0).ok_or(Fault::Overflow)?,
            owner: registry.row(),
            meta,
        })
    }
}

#[derive(Clone, Copy)]
struct CachedMeta(NonZeroU32);

impl CachedMeta {
    fn new<E>(object: ObjectId) -> Result<Self, Fault<E>> {
        NonZeroU32::new(!object.index())
            .map(Self)
            .ok_or(Fault::InvalidState)
    }

    const fn object(self) -> ObjectId {
        ObjectId::new(!self.0.get())
    }
}

type SavedRow<'a, 'd, H, R> = (Origin, SavedHeader<'a, 'd, H, R>);

#[derive(Clone, Copy)]
enum Origin {
    Source,
    Detached,
    Parked(Stamp),
    Inherited(CodeId),
    Adapter,
}

impl Origin {
    const SOURCE: u8 = 0;
    const DETACHED: u8 = 1;
    const INHERITED: u8 = 2;
    const ADAPTER: u8 = 3;

    fn read_header<'a, 'd, H, R>(
        decoder: &'a mut Decoder<'d, H, R>,
    ) -> Result<SavedRow<'a, 'd, H, R>, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        decoder.begin("saved_program")?;
        let origin = match decoder.named_u8("origin")? {
            Self::SOURCE => Self::Source,
            Self::DETACHED => Self::Detached,
            Self::INHERITED => Self::Inherited(CodeId(decoder.named_u32("inherited_from")?)),
            Self::ADAPTER if !decoder.legacy_jobs() => Self::Adapter,
            _ => return Err(SnapshotRecordError::Reference.into()),
        };
        Ok((origin, SavedHeader::read(decoder)?))
    }

    fn resolve<B, E>(
        self,
        id: CodeId,
        goal: Goal,
        slots: &Rows<'_, B>,
    ) -> Result<Option<CodeId>, Fault<E>>
    where
        B: AsRef<[u8]>,
    {
        match self {
            Self::Source => {
                if goal == Goal::Eval {
                    return Err(Fault::InvalidState);
                }
                Ok(Some(id))
            }
            Self::Detached => Ok(None),
            Self::Parked(_) => Err(Fault::InvalidState),
            Self::Adapter => {
                if goal != Goal::Script {
                    return Err(Fault::InvalidState);
                }
                Ok(None)
            }
            Self::Inherited(source) => {
                if goal != Goal::Eval || source.0 >= id.0 {
                    return Err(Fault::InvalidState);
                }
                Self::require_source(source, slots)?;
                Ok(Some(source))
            }
        }
    }

    fn require_source<B, E>(id: CodeId, slots: &Rows<'_, B>) -> Result<(), Fault<E>>
    where
        B: AsRef<[u8]>,
    {
        let index = usize::try_from(id.0).map_err(|_| Fault::Overflow)?;
        let slot = slots.at(index)?;
        if !matches!(slot.record.origin(), Self::Source)
            || slot.borrowed()?.options().goal == Goal::Eval
        {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }
}

/// A recorded load implies source origin. Encoding that invariant leaves
/// two words per slot for the restore indexes without allocating scratch.
#[derive(Clone, Copy)]
enum Recorded {
    Bare(Origin),
    Local(History),
    Shared(SharedRecord),
}

impl Recorded {
    const fn origin(&self) -> Origin {
        match self {
            Self::Bare(origin) => *origin,
            Self::Local(_) | Self::Shared(_) => Origin::Source,
        }
    }

    // The low bit separates shared identities and local requests. Pack
    // all three local IDs, including a presence bit for the optional type.
    fn load_key(&self) -> Option<u128> {
        match self {
            Self::Bare(_) => None,
            Self::Shared(shared) => Some((u128::from(shared.identity.0) << 1) | 1),
            Self::Local(history) => {
                let kind = history
                    .name
                    .module_type
                    .map_or(0, |id| (u128::from(id.index()) << 1) | 1);
                let request = (kind << 32) | u128::from(history.referrer.0);
                let name = (request << 32) | u128::from(history.name.specifier.index());
                Some(name << 1)
            }
        }
    }
}

/// A linked module can still be unevaluated when an earlier dependency
/// throws. A later import may evaluate it without recreating its bindings.
#[derive(Clone, Copy)]
struct SharedRecord {
    identity: ModuleIdentity,
    namespace: ObjectId,
    completion: Option<Result<(), Value>>,
}

impl SharedRecord {
    fn find<'a, B, E>(
        slots: &Rows<'a, B>,
        identity: ModuleIdentity,
        mut work: impl FnMut() -> Result<(), Fault<E>>,
    ) -> Result<Option<(usize, &'a Self)>, Fault<E>> {
        for index in 0..slots.prefix.len() {
            work()?;
            let slot = slots.at(index)?;
            if let Recorded::Shared(shared) = &slot.record
                && shared.identity == identity
            {
                return Ok(Some((index, shared)));
            }
        }
        Ok(None)
    }
}

#[derive(Clone, Copy)]
struct History {
    referrer: CodeId,
    name: ModuleName,
    result: Result<ObjectId, Value>,
}

impl History {
    fn check_root<E>(&self, id: CodeId, origin: Origin, goal: Goal) -> Result<(), Fault<E>> {
        if self.referrer.0 >= id.0 || !matches!(origin, Origin::Source) || goal != Goal::Module {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    fn find<B, E>(
        slots: &Rows<'_, B>,
        referrer: CodeId,
        name: ModuleName,
        mut work: impl FnMut() -> Result<(), Fault<E>>,
    ) -> Result<Option<usize>, Fault<E>> {
        for index in 0..slots.prefix.len() {
            work()?;
            let slot = slots.at(index)?;
            if let Recorded::Local(history) = slot.record
                && history.referrer == referrer
                && history.name == name
            {
                return Ok(Some(index));
            }
        }
        Ok(None)
    }

    fn read<H, R>(
        input: &mut Decoder<'_, H, R>,
        id: CodeId,
        origin: Origin,
        prior: &Rows<'_, H::BytecodeBuffer>,
        typed: bool,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: ProgramHost,
        R: Reader,
    {
        let referrer = CodeId(input.named_u32("referrer")?);
        let mut name = ModuleName::source(StringId::new(input.named_u32("specifier")?));
        if typed {
            name.module_type = Some(StringId::new(input.named_u32("module_type")?));
        }
        let result = if input.named_flag("resolved")? {
            Ok(ObjectId::new(input.named_u32("namespace_id")?))
        } else {
            Err(input.named_value("rejection")?)
        };
        let history = Self {
            referrer,
            name,
            result,
        };
        history
            .check_root(id, origin, Goal::Module)
            .map_err(SnapshotError::link)?;
        Origin::require_source(referrer, prior).map_err(SnapshotError::link)?;
        Ok(history)
    }
}

/// Until transfer succeeds, unwind or rejection restores the old bank.
struct Replacement<'a, B> {
    next: &'a mut Metered<B>,
    previous: Option<Metered<B>>,
}

impl<B> Drop for Replacement<'_, B> {
    fn drop(&mut self) {
        if let Some(previous) = self.previous.take() {
            drop(mem::replace(self.next, previous));
        }
    }
}

/// A move is reversible until the old storage charge is released.
struct Transfer<'a, B> {
    source: &'a mut [ProgramSlot<B>],
    target: &'a mut [ProgramSlot<B>],
    registry: Option<Registry>,
    moved: usize,
}

impl<B> Transfer<'_, B> {
    fn commit<H>(mut self, host: &H, budget: &mut Budget) -> Result<(), Fault<H::Error>>
    where
        H: Host,
    {
        if self.source.len() != self.target.len() {
            return Err(Fault::Capacity);
        }
        let bytes = mem::size_of_val(self.source);
        for (old, new) in self.source.iter_mut().zip(self.target.iter_mut()) {
            budget.check(host)?;
            old.row(self.moved, self.registry)?;
            self.moved = self.moved.checked_add(1).ok_or(Fault::Overflow)?;
            mem::swap(old, new);
        }
        budget.check(host)?;
        budget.release(live::MemoryBytes, bytes)?;
        self.moved = 0;
        Ok(())
    }
}

impl<B> Drop for Transfer<'_, B> {
    fn drop(&mut self) {
        for (old, new) in self
            .source
            .iter_mut()
            .zip(self.target.iter_mut())
            .take(self.moved)
        {
            mem::swap(old, new);
        }
    }
}

/// Every pre-marker Wasm installer ran as the first script in a pristine
/// realm, capturing the reserved bridge binding. Slot indices persist across
/// migrations, including v34 re-saves as ordinary source. Such wrappers
/// can use a wrong referrer or prototype even without the native bridge.
/// Refuse this ambiguous first script. Never infer an adapter grant.
fn reject_untagged_bridge<H, R>(
    decoder: &mut Decoder<'_, H, R>,
    code: &Program<&[u8]>,
) -> Result<(), SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    const BRIDGE: &str = "__willclimb";
    for id in 0..code.layout().constants {
        decoder.check()?;
        if let Constant::String(text) = code.constant(ConstantId(id)).ok_or(Fault::Capacity)?
            && code
                .text(text)
                .ok_or(Fault::Capacity)?
                .eq(BRIDGE.encode_utf16())
        {
            return Err(SnapshotRecordError::MissingAdapterOrigin.into());
        }
    }
    Ok(())
}
