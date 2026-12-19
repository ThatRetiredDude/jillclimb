//! Immutable code retained by closures and modules in a single realm.

#![no_std]

use core::future::Future;
use core::mem;
use core::pin::pin;

use jillclimb_bytecode::{
    CodeHost, Constant, ConstantId, Function, FunctionId, Goal, Program, SnapshotOrigin,
};
use jillclimb_gc::{Gc, Result as GcResult, Space};
use jillclimb_heap_storage::Storage;
use jillclimb_policy::{Budget, Fault, Host, Reservation, Resource};
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError, SnapshotRecordError, Writer};
use jillclimb_value::{ModuleIdentity, ModuleName, ObjectId, StringId, Value};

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
    slots: Storage<H::ProgramBuffer>,
    count: u32,
    issued: u64,
}

impl<H: ProgramHost> Programs<H> {
    pub const fn new() -> Self {
        Self {
            slots: Storage::empty(),
            count: 0,
            issued: 0,
        }
    }

    /// Hold one complete, verified image for all reads in a lookup.
    pub fn borrowed(&self, id: CodeId) -> Result<Program<&[u8]>, Fault<H::Error>> {
        self.slot(id)?.borrowed()
    }

    /// A loader may remember a source across collections. The ordinal
    /// follows its program and is never reused in this running instance.
    pub fn source_identity(&self, id: CodeId) -> Result<u64, Fault<H::Error>> {
        Ok(self.slot(id)?.serial)
    }

    pub fn gc_len(&self) -> GcResult<usize> {
        usize::try_from(self.count).map_err(|_| Fault::Overflow)
    }

    pub fn gc_borrowed(&self, id: CodeId) -> GcResult<Program<&[u8]>> {
        self.slot(id)?.borrowed()
    }

    /// Reimport must find the same module, namespace and evaluation result.
    pub fn gc_roots(&mut self, gc: &mut Gc<'_>) -> GcResult {
        for id in 0..self.count {
            gc.check()?;
            if self.gc_borrowed(CodeId(id))?.options().goal == Goal::Module {
                gc.index(Space::Program, id)?;
            }
        }
        Ok(())
    }

    pub fn gc_visit(&mut self, id: u32, gc: &mut Gc<'_>) -> GcResult {
        let index = usize::try_from(id).map_err(|_| Fault::Overflow)?;
        let slot = self
            .slots
            .write()?
            .get_mut(index)
            .ok_or(Fault::InvalidState)?;
        if let Some(meta) = &mut slot.meta {
            *meta = gc.object(*meta)?;
        }
        match &mut slot.record {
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
        Ok(())
    }

    pub fn gc_compact(&mut self, gc: &mut Gc<'_>, budget: &mut Budget) -> GcResult {
        let mut count = 0;
        for id in 0..self.count {
            gc.check()?;
            let index = usize::try_from(id).map_err(|_| Fault::Overflow)?;
            if let Some(target) = gc.mapped(Space::Program, id)? {
                self.gc_visit(id, gc)?;
                if target != id {
                    let slots = self.slots.write()?;
                    let slot = mem::take(slots.get_mut(index).ok_or(Fault::Capacity)?);
                    let dest = usize::try_from(target).map_err(|_| Fault::Overflow)?;
                    *slots.get_mut(dest).ok_or(Fault::Capacity)? = slot;
                }
                count = target.checked_add(1).ok_or(Fault::Overflow)?;
            } else {
                let slot = self.slots.write()?.get_mut(index).ok_or(Fault::Capacity)?;
                let bytes = slot.code.as_ref().ok_or(Fault::InvalidState)?.byte_len();
                *slot = ProgramSlot::default();
                budget.release(Resource::MemoryBytes, bytes)?;
            }
        }
        self.count = count;
        if count == 0 {
            let bytes = mem::size_of_val(self.slots.read()?);
            self.slots = Storage::empty();
            budget.release(Resource::MemoryBytes, bytes)?;
        }
        Ok(())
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
        let slot = slots.get(index).ok_or(Fault::InvalidState)?;
        let goal = slot.borrowed()?.options().goal;
        slot.record.origin().resolve(id, goal, slots)
    }

    /// Host-installed adapter frames forward the active script or module.
    /// Detached guest code instead ends the lookup with no referrer.
    pub fn is_adapter(&self, id: CodeId) -> Result<bool, Fault<H::Error>> {
        Ok(matches!(self.slot(id)?.record.origin(), Origin::Adapter))
    }

    /// Resolve a defining program to the only identity a job may retain.
    pub fn script_or_module(
        &self,
        code: CodeId,
    ) -> Result<Option<ScriptOrModule>, Fault<H::Error>> {
        Ok(self.source_of(code)?.map(ScriptOrModule))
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
        let slots = self.occupied()?;
        Origin::require_source(referrer, slots)?;
        let found = History::find(slots, referrer, name.into(), || {
            budget.charge(host, Resource::Fuel, 1)
        })?;
        let Some(index) = found else {
            return Ok(None);
        };
        let slot = slots.get(index).ok_or(Fault::InvalidState)?;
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
        if code.0 >= self.count || self.loaded(host, budget, referrer, name)?.is_some() {
            return Err(Fault::InvalidState);
        }
        let index = usize::try_from(code.0).map_err(|_| Fault::Overflow)?;
        let slot = self.slots.write()?.get_mut(index).ok_or(Fault::Capacity)?;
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

    pub fn shared(&self, code: CodeId) -> Result<Option<Shared>, Fault<H::Error>> {
        Ok(match self.slot(code)?.record {
            Recorded::Shared(shared) => Some(shared),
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
    ) -> Result<Option<(CodeId, Shared)>, Fault<H::Error>>
    where
        B: AsRef<[u8]>,
    {
        let found = Shared::find(self.occupied()?, identity, || {
            budget.charge(host, Resource::Fuel, 1)
        })?;
        let Some((index, module)) = found else {
            return Ok(None);
        };
        let code = CodeId(u32::try_from(index).map_err(|_| Fault::Overflow)?);
        target.admit(host, budget)?;
        let current = target.borrowed().ok_or(Fault::Capacity)?;
        if !self.borrowed(code)?.identical(host, budget, &current)? {
            return Err(Fault::InvalidState);
        }
        Ok(Some((code, module)))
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
            || Shared::find(self.occupied()?, identity, || {
                budget.charge(host, Resource::Fuel, 1)
            })?
            .is_some()
        {
            return Err(Fault::InvalidState);
        }
        let index = usize::try_from(code.0).map_err(|_| Fault::Overflow)?;
        let slot = self.slots.write()?.get_mut(index).ok_or(Fault::Capacity)?;
        if !matches!(slot.record, Recorded::Bare(Origin::Source)) {
            return Err(Fault::InvalidState);
        }
        slot.record = Recorded::Shared(Shared {
            identity,
            namespace,
            completion: None,
        });
        Ok(())
    }

    pub fn evaluated(
        &mut self,
        code: CodeId,
        result: Result<(), Value>,
    ) -> Result<(), Fault<H::Error>> {
        if code.0 >= self.count {
            return Err(Fault::InvalidState);
        }
        let index = usize::try_from(code.0).map_err(|_| Fault::Overflow)?;
        let slot = self.slots.write()?.get_mut(index).ok_or(Fault::Capacity)?;
        if let Recorded::Shared(shared) = &mut slot.record {
            if shared.completion.is_some() {
                return Err(Fault::InvalidState);
            }
            shared.completion = Some(result);
        }
        Ok(())
    }

    /// Borrow the identity cache of one retained module. A reusable
    /// compiled program never contains realm-local object references.
    pub fn import_meta(&mut self, id: CodeId) -> Result<&mut Option<ObjectId>, Fault<H::Error>> {
        if id.0 >= self.count {
            return Err(Fault::InvalidState);
        }
        let index = usize::try_from(id.0).map_err(|_| Fault::Overflow)?;
        let slot = self.slots.write()?.get_mut(index).ok_or(Fault::Capacity)?;
        if slot
            .code
            .as_ref()
            .ok_or(Fault::InvalidState)?
            .options()
            .goal
            != Goal::Module
        {
            return Err(Fault::InvalidState);
        }
        Ok(&mut slot.meta)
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
        let count = usize::from(program.options().goal == Goal::Module);
        let mut modules = budget.reserve(host, Resource::Modules, count)?;
        let (code, mut memory) = pin!(program.duplicate(host, &mut modules)).await?;
        let id = pin!(self.insert(host, &mut memory, code, Origin::Source)).await?;
        memory.keep();
        modules.keep();
        Ok(id)
    }

    /// Only the host installation path may designate a trusted adapter.
    /// Ordinary executions of the same bytecode still get a fresh source.
    pub async fn retain_adapter<B>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        program: &Program<B>,
    ) -> Result<AdapterId, Fault<H::Error>>
    where
        B: AsRef<[u8]> + Sync,
    {
        if program.options().goal != Goal::Script {
            return Err(Fault::InvalidState);
        }
        let (code, mut memory) = pin!(program.duplicate(host, budget)).await?;
        let id = pin!(self.insert(host, &mut memory, code, Origin::Adapter)).await?;
        memory.keep();
        Ok(AdapterId(id))
    }

    /// Accept owned code and its exact live charge from compilation in this
    /// realm. A failed or cancelled transfer releases both.
    pub fn adopt(
        &mut self,
        host: &H,
        code: Program<H::BytecodeBuffer>,
        memory: Reservation<'_>,
    ) -> impl Future<Output = Result<CodeId, Fault<H::Error>>> {
        self.adopt_from(host, code, memory, None)
    }

    /// Dynamic functions and eval inherit the defining execution context's
    /// script or module. Flatten nested generation into a single backward link.
    pub async fn adopt_from(
        &mut self,
        host: &H,
        code: Program<H::BytecodeBuffer>,
        mut memory: Reservation<'_>,
        caller: Option<CodeId>,
    ) -> Result<CodeId, Fault<H::Error>> {
        code.admit(host, &mut memory)?;
        if memory.storage_bytes() != Some(code.byte_len()) {
            return Err(Fault::InvalidState);
        }
        let mut origin = Origin::Detached;
        if let Some(caller) = caller {
            if code.options().goal != Goal::Eval {
                return Err(Fault::InvalidState);
            }
            if let Some(source) = self.source_of(caller)? {
                origin = Origin::Inherited(source);
            }
        }
        let count = usize::from(code.options().goal == Goal::Module);
        let mut modules = memory.reserve(host, Resource::Modules, count)?;
        let id = pin!(self.insert(host, &mut modules, code, origin)).await?;
        modules.keep();
        memory.keep();
        Ok(id)
    }

    async fn insert(
        &mut self,
        host: &H,
        budget: &mut Budget,
        code: Program<H::BytecodeBuffer>,
        origin: Origin,
    ) -> Result<CodeId, Fault<H::Error>> {
        let id = CodeId(self.count);
        let issued = self.issued.checked_add(1).ok_or(Fault::Overflow)?;
        let count = self.count.checked_add(1).ok_or(Fault::Overflow)?;
        let size = usize::try_from(count).map_err(|_| Fault::Overflow)?;
        let index = usize::try_from(self.count).map_err(|_| Fault::Overflow)?;
        if size <= self.slots.capacity() {
            let target = self.slots.write()?.get_mut(index).ok_or(Fault::Capacity)?;
            budget.charge_fuel(host, 1).await?;
            *target = ProgramSlot::new(code, origin, self.issued);
            self.issued = issued;
            self.count = count;
            return Ok(id);
        }
        let bound = usize::try_from(u32::MAX).map_err(|_| Fault::Overflow)?;
        let capacity = budget.growth::<ProgramSlot<H::BytecodeBuffer>, _>(
            self.slots.capacity(),
            size,
            bound,
        )?;
        budget.charge_fuel(host, capacity).await?;
        let (buffer, mut memory) =
            pin!(budget.storage(host, capacity, || host.program_buffer(capacity))).await?;
        let mut slots = Storage::accepted(buffer, capacity);
        let buffer = slots.write()?;
        let (prefix, tail) = buffer.split_at_mut_checked(index).ok_or(Fault::Capacity)?;
        let (last, spare) = tail.split_first_mut().ok_or(Fault::Capacity)?;
        for slot in spare {
            memory.check(host)?;
            *slot = ProgramSlot::default();
        }
        if self.slots.capacity() != 0 {
            Transfer {
                source: self.slots.write()?,
                target: prefix,
                moved: 0,
            }
            .commit(host, &mut memory)?;
        } else {
            memory.check(host)?;
        }
        *last = ProgramSlot::new(code, origin, self.issued);
        self.issued = issued;
        self.slots = slots;
        self.count = count;
        memory.keep();
        Ok(id)
    }

    fn slot<E>(&self, id: CodeId) -> Result<&ProgramSlot<H::BytecodeBuffer>, Fault<E>> {
        let index = usize::try_from(id.0).map_err(|_| Fault::Overflow)?;
        self.occupied()?.get(index).ok_or(Fault::InvalidState)
    }

    fn occupied<E>(&self) -> Result<&[ProgramSlot<H::BytecodeBuffer>], Fault<E>> {
        let slots = self.slots.read()?;
        let count = usize::try_from(self.count).map_err(|_| Fault::Overflow)?;
        slots.get(..count).ok_or(Fault::Capacity)
    }

    /// `import.meta` objects belong to distinct modules. Check the deferred
    /// heap links before publishing any code or mutable realm state.
    pub fn check_meta<R>(
        &self,
        input: &mut Decoder<'_, H, R>,
        mut check: impl FnMut(
            &mut Decoder<'_, H, R>,
            ObjectId,
        ) -> Result<(), SnapshotError<H::Error, R::Error>>,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        if input.expected(Resource::Modules) == 0 {
            return Ok(());
        }
        // Uniqueness was checked while decoding the program table. The
        // heap is now available to check the object each ID refers to.
        for slot in self.occupied()?.iter().rev() {
            input.check()?;
            if let Some(meta) = slot.meta {
                check(input, meta)?;
            }
        }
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
        for (index, slot) in slots.iter().enumerate() {
            input.check()?;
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
                Origin::require_source(history.referrer, slots).map_err(SnapshotError::link)?;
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
        encoder.begin("programs")?;
        encoder.named_u32("count", self.count)?;
        encoder.named_u32(
            "capacity",
            u32::try_from(self.slots.capacity()).map_err(|_| Fault::Overflow)?,
        )?;
        for slot in self.occupied()? {
            let program = slot.code.as_ref().ok_or(Fault::InvalidState)?;
            encoder.begin("saved_program")?;
            match slot.record.origin() {
                Origin::Source => encoder.named_u8("origin", Origin::SOURCE)?,
                Origin::Detached => encoder.named_u8("origin", Origin::DETACHED)?,
                Origin::Adapter => encoder.named_u8("origin", Origin::ADAPTER)?,
                Origin::Inherited(source) => {
                    encoder.named_u8("origin", Origin::INHERITED)?;
                    encoder.named_u32("inherited_from", source.0)?;
                }
            }
            program.write_snapshot(encoder)?;
            if program.options().goal == Goal::Module {
                encoder.named_flag("has_import_meta", slot.meta.is_some())?;
                if let Some(meta) = slot.meta {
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
        // Collection can leave a partial prefix of any previously valid
        // table. The checkpoint bounds the original reservation below.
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
        decoder.require_store::<ProgramSlot<H::BytecodeBuffer>>(budget, capacity)?;
        decoder.require_remaining(
            size.checked_mul(size_of::<u32>())
                .ok_or(SnapshotError::Invalid)?,
        )?;
        decoder.check()?;
        let mut modules = budget.reserve(host, Resource::Modules, expected)?;
        let (buffer, mut memory) =
            pin!(modules.storage(host, capacity, || host.program_buffer(capacity))).await?;
        let mut slots = Storage::accepted(buffer, capacity);
        let buffer = slots.write()?;
        let (occupied, spare) = buffer.split_at_mut_checked(size).ok_or(Fault::Capacity)?;
        for slot in spare {
            memory.check(host)?;
            *slot = ProgramSlot::default();
        }
        for index in 0..size {
            let (prior, rest) = occupied
                .split_at_mut_checked(index)
                .ok_or(Fault::Capacity)?;
            let slot = rest.first_mut().ok_or(Fault::Capacity)?;
            decoder.begin("saved_program")?;
            let origin = match decoder.named_u8("origin")? {
                Origin::SOURCE => Origin::Source,
                Origin::DETACHED => Origin::Detached,
                Origin::INHERITED => {
                    Origin::Inherited(CodeId(decoder.named_u32("inherited_from")?))
                }
                Origin::ADAPTER if !decoder.legacy_jobs() => Origin::Adapter,
                _ => return Err(SnapshotRecordError::Reference.into()),
            };
            let (code, guard) = match origin {
                Origin::Adapter => {
                    pin!(Program::read_saved(
                        host,
                        &mut memory,
                        decoder,
                        SnapshotOrigin::HostAdapter
                    ))
                    .await?
                }
                Origin::Source | Origin::Detached | Origin::Inherited(_) => {
                    pin!(Program::read_snapshot(host, &mut memory, decoder)).await?
                }
            };
            let id = CodeId(u32::try_from(index).map_err(|_| SnapshotRecordError::Size)?);
            let goal = code.options().goal;
            origin
                .resolve(id, goal, prior)
                .map_err(SnapshotError::link)?;
            if index == 0
                && decoder.legacy_adapter_origin()
                && goal == Goal::Script
                && matches!(origin, Origin::Source)
            {
                reject_untagged_bridge(decoder, &code.borrowed().ok_or(Fault::Capacity)?)?;
            }
            let module = goal == Goal::Module;
            let meta = if module && decoder.named_flag("has_import_meta")? {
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
                        Recorded::Local(History::read(decoder, id, origin, prior, tag == 2)?)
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
                        Recorded::Shared(Shared {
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
            guard.keep();
            memory.reclaim_storage(code.byte_len())?;
            *slot = ProgramSlot {
                code: Some(code),
                meta,
                record,
                serial: 0,
            };
        }
        decoder.end()?;
        if expected != 0 {
            return Err(SnapshotRecordError::Usage(Resource::Modules).into());
        }
        if decoder.expected(Resource::Modules) > 1 {
            ProgramSlot::check_unique(occupied, decoder, |slot| {
                slot.meta.map(|id| u128::from(id.index()))
            })?;
            ProgramSlot::check_unique(occupied, decoder, |slot| slot.record.load_key())?;
        }
        // Loader associations end on restore. Assign new identities only
        // after uniqueness checks release their temporary search links.
        for (id, slot) in (0..count).zip(occupied) {
            decoder.check()?;
            slot.serial = u64::from(id);
        }
        memory.check(host)?;
        memory.keep();
        modules.keep();
        Ok(Self {
            slots,
            count,
            issued: u64::from(count),
        })
    }
}

impl<H: ProgramHost> Default for Programs<H> {
    fn default() -> Self {
        Self::new()
    }
}

/// Unpublished dynamic programs waiting for a guest callback. This stack
/// belongs to one evaluation. Its entries cannot be addressed by closures
/// or included in a realm snapshot.
pub struct Pending<H: ProgramHost>(Programs<H>);

impl<H: ProgramHost> Pending<H> {
    pub const fn new() -> Self {
        Self(Programs::new())
    }

    pub const fn is_empty(&self) -> bool {
        self.0.count == 0
    }

    pub async fn push(
        &mut self,
        host: &H,
        code: Program<H::BytecodeBuffer>,
        memory: Reservation<'_>,
    ) -> Result<PendingId, Fault<H::Error>> {
        if code.options().goal != Goal::Eval {
            return Err(Fault::InvalidState);
        }
        let id = pin!(self.0.adopt(host, code, memory)).await?;
        Ok(PendingId(id.0))
    }

    /// Return the last program and transfer its live charge to an empty
    /// storage guard. Release all temporary table capacity at depth zero.
    pub fn pop(
        &mut self,
        host: &H,
        memory: &mut Reservation<'_>,
        id: PendingId,
    ) -> Result<Program<H::BytecodeBuffer>, Fault<H::Error>> {
        let table = &mut self.0;
        if table.count.checked_sub(1) != Some(id.0) || memory.storage_bytes() != Some(0) {
            return Err(Fault::InvalidState);
        }
        let index = usize::try_from(id.0).map_err(|_| Fault::Overflow)?;
        let buffer = table.slots.write()?;
        let bytes = size_of_val(buffer);
        let slot = buffer.get_mut(index).ok_or(Fault::Capacity)?;
        let program = slot.code.as_ref().ok_or(Fault::InvalidState)?;
        memory.charge(host, Resource::Fuel, 1)?;
        memory.reclaim_storage(program.byte_len())?;
        let code = slot.code.take().ok_or(Fault::InvalidState)?;
        table.count = id.0;
        if table.count == 0 {
            table.slots = Storage::empty();
            memory.release(Resource::MemoryBytes, bytes)?;
            memory.check(host)?;
        }
        Ok(code)
    }
}

impl<H: ProgramHost> Default for Pending<H> {
    fn default() -> Self {
        Self::new()
    }
}

/// A position on the current evaluation's pending stack.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PendingId(u32);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CodeId(pub u32);

/// A real script or module in this store. Generated and adapter code may
/// never appear as the referrer of an import.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ScriptOrModule(CodeId);

impl ScriptOrModule {
    pub fn gc(&mut self, gc: &mut Gc<'_>) -> GcResult {
        self.0 = CodeId(gc.index(Space::Program, self.code().0)?);
        Ok(())
    }

    pub const fn code(self) -> CodeId {
        self.0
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

/// Guest outcome of an evaluated dynamic module. No loader identity is
/// retained. A resolution for the same name must match this program.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Load {
    pub code: CodeId,
    pub result: Result<ObjectId, Value>,
}

/// One view of the immutable code and the dynamic load recorded for it.
pub struct Module<'a> {
    pub program: Program<&'a [u8]>,
    pub result: Option<Result<ObjectId, Value>>,
}

/// The owned program is private so the host can initialize empty slots
/// without being able to construct an executable from unverified data.
pub struct ProgramSlot<B> {
    code: Option<Program<B>>,
    meta: Option<ObjectId>,
    record: Recorded,
    serial: u64,
}

impl<B: AsRef<[u8]>> ProgramSlot<B> {
    const fn new(code: Program<B>, origin: Origin, serial: u64) -> Self {
        Self {
            code: Some(code),
            meta: None,
            record: Recorded::Bare(origin),
            serial,
        }
    }

    /// A digital search tree visits at most one prior slot per key bit.
    /// Its links are private to each pass; code IDs and wire order never move.
    fn check_unique<H, R>(
        slots: &mut [Self],
        input: &mut Decoder<'_, H, R>,
        key: impl Fn(&Self) -> Option<u128>,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        let mut root = None;
        'insert: for index in 0..slots.len() {
            input.check()?;
            let slot = slots.get_mut(index).ok_or(Fault::Capacity)?;
            let Some(value) = key(slot) else { continue };
            slot.serial = 0;
            let Some(mut at) = root else {
                root = Some(index);
                continue;
            };
            let mut path = value;
            for _ in 0..=u128::BITS {
                input.check()?;
                let node = slots.get_mut(at).ok_or(Fault::Capacity)?;
                if key(node) == Some(value) {
                    return Err(SnapshotError::Invalid);
                }
                // Each half of the unpublished serial holds one link.
                // Index zero can only be the root, never a child.
                let shift = if path & 1 == 0 { 0 } else { u32::BITS };
                let child = (node.serial >> shift) & u64::from(u32::MAX);
                if child == 0 {
                    let index = u32::try_from(index).map_err(|_| SnapshotError::Invalid)?;
                    node.serial |= u64::from(index) << shift;
                    continue 'insert;
                }
                at = usize::try_from(child).map_err(|_| Fault::Overflow)?;
                path >>= 1;
            }
            return Err(SnapshotError::Invalid);
        }
        Ok(())
    }

    fn borrowed<E>(&self) -> Result<Program<&[u8]>, Fault<E>> {
        self.code
            .as_ref()
            .ok_or(Fault::InvalidState)?
            .borrowed()
            .ok_or(Fault::Capacity)
    }

    fn outcome<E>(&self, code: CodeId) -> Result<Option<Load>, Fault<E>> {
        let history = match self.record {
            Recorded::Local(history) => history,
            Recorded::Shared(shared) => return Ok(shared.outcome(code)),
            Recorded::Bare(_) => return Ok(None),
        };
        history.check_root(code, self.record.origin(), self.borrowed()?.options().goal)?;
        Ok(Some(Load {
            code,
            result: history.result,
        }))
    }
}

impl<B> Default for ProgramSlot<B> {
    fn default() -> Self {
        Self {
            code: None,
            meta: None,
            record: Recorded::Bare(Origin::Detached),
            serial: 0,
        }
    }
}

#[derive(Clone, Copy)]
enum Origin {
    Source,
    Detached,
    Inherited(CodeId),
    Adapter,
}

impl Origin {
    const SOURCE: u8 = 0;
    const DETACHED: u8 = 1;
    const INHERITED: u8 = 2;
    const ADAPTER: u8 = 3;

    fn resolve<B, E>(
        self,
        id: CodeId,
        goal: Goal,
        slots: &[ProgramSlot<B>],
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

    fn require_source<B, E>(id: CodeId, slots: &[ProgramSlot<B>]) -> Result<(), Fault<E>>
    where
        B: AsRef<[u8]>,
    {
        let index = usize::try_from(id.0).map_err(|_| Fault::Overflow)?;
        let slot = slots.get(index).ok_or(Fault::InvalidState)?;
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
    Shared(Shared),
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
pub struct Shared {
    pub identity: ModuleIdentity,
    pub namespace: ObjectId,
    completion: Option<Result<(), Value>>,
}

impl Shared {
    pub fn outcome(self, code: CodeId) -> Option<Load> {
        Some(Load {
            code,
            result: self.completion?.map(|()| self.namespace),
        })
    }

    fn find<B, E>(
        slots: &[ProgramSlot<B>],
        identity: ModuleIdentity,
        mut work: impl FnMut() -> Result<(), E>,
    ) -> Result<Option<(usize, Self)>, E> {
        for (index, slot) in slots.iter().enumerate() {
            work()?;
            if let Recorded::Shared(shared) = slot.record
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
        slots: &[ProgramSlot<B>],
        referrer: CodeId,
        name: ModuleName,
        mut work: impl FnMut() -> Result<(), E>,
    ) -> Result<Option<usize>, E> {
        for (index, slot) in slots.iter().enumerate() {
            work()?;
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
        prior: &[ProgramSlot<H::BytecodeBuffer>],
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

/// A move is reversible until the old storage charge is released.
struct Transfer<'a, B> {
    source: &'a mut [ProgramSlot<B>],
    target: &'a mut [ProgramSlot<B>],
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
            if old.code.is_none() {
                return Err(Fault::InvalidState);
            }
            self.moved = self.moved.checked_add(1).ok_or(Fault::Overflow)?;
            mem::swap(old, new);
        }
        budget.check(host)?;
        budget.release(Resource::MemoryBytes, bytes)?;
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
