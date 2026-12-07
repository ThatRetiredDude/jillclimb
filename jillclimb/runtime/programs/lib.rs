//! Immutable code retained by closures and modules in a single realm.

#![no_std]

use core::future::Future;
use core::mem;
use core::pin::pin;

use jillclimb_bytecode::{CodeHost, Function, FunctionId, Goal, Program};
use jillclimb_heap_storage::Storage;
use jillclimb_policy::{Budget, Fault, Host, Reservation, Resource};
use jillclimb_snapshot::{
    Decoder, Encoder, MigrationError, MigrationIssue, Reader, Section, SnapshotAnchor,
    SnapshotError, SnapshotOrigin, SnapshotRecordError, SnapshotVersion, Store, Writer,
};
use jillclimb_value::ObjectId;

/// Return exclusively owned, initialized slots. Both slice views must expose
/// the same stable storage. A pending request must release storage on drop.
pub trait ProgramHost: CodeHost {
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
}

impl<H: ProgramHost> Programs<H> {
    pub const fn new() -> Self {
        Self {
            slots: Storage::empty(),
            count: 0,
        }
    }

    /// Hold one complete, verified image for all reads in a lookup.
    pub fn borrowed(&self, id: CodeId) -> Result<Program<&[u8]>, Fault<H::Error>> {
        let index = usize::try_from(id.0).map_err(|_| Fault::Overflow)?;
        self.occupied()?
            .get(index)
            .ok_or(Fault::InvalidState)?
            .code
            .as_ref()
            .ok_or(Fault::InvalidState)?
            .borrowed()
            .ok_or(Fault::Capacity)
    }

    /// A missing function is an invalid link. An incomplete image is a
    /// storage fault even if the requested record is still visible.
    pub fn function(&self, id: CodeId, function: FunctionId) -> Result<Function, Fault<H::Error>> {
        self.borrowed(id)?
            .function(function)
            .ok_or(Fault::InvalidState)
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
        let count = usize::from(program.options().goal == Goal::Module);
        let mut modules = budget.reserve(host, Resource::Modules, count)?;
        let (code, mut memory) = pin!(program.duplicate(host, &mut modules)).await?;
        let id = pin!(self.insert(host, &mut memory, code)).await?;
        memory.keep();
        modules.keep();
        Ok(id)
    }

    /// Accept owned code and its exact live charge from compilation in this
    /// realm. A failed or cancelled transfer releases both.
    pub async fn adopt(
        &mut self,
        host: &H,
        code: Program<H::BytecodeBuffer>,
        mut memory: Reservation<'_>,
    ) -> Result<CodeId, Fault<H::Error>> {
        code.admit(host, &mut memory)?;
        if memory.storage_bytes() != Some(code.byte_len()) {
            return Err(Fault::InvalidState);
        }
        let count = usize::from(code.options().goal == Goal::Module);
        let mut modules = memory.reserve(host, Resource::Modules, count)?;
        let id = pin!(self.insert(host, &mut modules, code)).await?;
        modules.keep();
        memory.keep();
        Ok(id)
    }

    async fn insert(
        &mut self,
        host: &H,
        budget: &mut Budget,
        code: Program<H::BytecodeBuffer>,
    ) -> Result<CodeId, Fault<H::Error>> {
        let id = CodeId(self.count);
        let count = self.count.checked_add(1).ok_or(Fault::Overflow)?;
        let size = usize::try_from(count).map_err(|_| Fault::Overflow)?;
        let index = usize::try_from(self.count).map_err(|_| Fault::Overflow)?;
        if size <= self.slots.capacity() {
            let target = self.slots.write()?.get_mut(index).ok_or(Fault::Capacity)?;
            budget.charge(host, Resource::Fuel, 1)?;
            *target = ProgramSlot {
                code: Some(code),
                meta: None,
            };
            self.count = count;
            return Ok(id);
        }
        let bound = usize::try_from(u32::MAX).map_err(|_| Fault::Overflow)?;
        let capacity = budget.growth::<ProgramSlot<H::BytecodeBuffer>, _>(
            self.slots.capacity(),
            size,
            bound,
        )?;
        budget.charge(host, Resource::Fuel, capacity)?;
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
        *last = ProgramSlot {
            code: Some(code),
            meta: None,
        };
        self.slots = slots;
        self.count = count;
        memory.keep();
        Ok(id)
    }

    fn occupied(&self) -> Result<&[ProgramSlot<H::BytecodeBuffer>], Fault<H::Error>> {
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
        let mut slots = self.occupied()?;
        while let Some((last, prior)) = slots.split_last() {
            input.work(1)?;
            if let Some(meta) = last.meta {
                check(input, meta)?;
                for earlier in prior {
                    input.work(1)?;
                    if earlier.meta == Some(meta) {
                        return Err(SnapshotError::Invalid);
                    }
                }
            }
            slots = prior;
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
        encoder.u32(self.count)?;
        encoder.u32(u32::try_from(self.slots.capacity()).map_err(|_| Fault::Overflow)?)?;
        for slot in self.occupied()? {
            let program = slot.code.as_ref().ok_or(Fault::InvalidState)?;
            program.write_snapshot(encoder)?;
            if program.options().goal == Goal::Module {
                encoder.flag(slot.meta.is_some())?;
                if let Some(meta) = slot.meta {
                    encoder.u32(meta.index())?;
                }
            }
        }
        Ok(())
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
        let schema = SlotSchema::for_origin(decoder.origin(), expected)?;
        let count = decoder.u32()?;
        let size = usize::try_from(count).map_err(|_| SnapshotError::Invalid)?;
        let capacity = usize::try_from(decoder.u32()?).map_err(|_| SnapshotError::Invalid)?;
        if expected > size {
            return Err(SnapshotRecordError::Usage(Resource::Modules).into());
        }
        // Growth either fits exactly or doubles an earlier full table.
        if capacity < size
            || (capacity > size && (!capacity.is_multiple_of(2) || capacity >> 1 >= size))
        {
            return Err(SnapshotError::Invalid);
        }
        if capacity == 0 {
            budget.check(host)?;
            return Ok(Self::new());
        }
        decoder.require_store::<ProgramSlot<H::BytecodeBuffer>>(
            budget,
            Store::Programs,
            capacity,
            capacity,
        )?;
        decoder.require_remaining(
            size.checked_mul(size_of::<u32>())
                .ok_or(SnapshotError::Invalid)?,
        )?;
        decoder.work(capacity)?;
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
        for slot in occupied {
            let (code, guard) =
                pin!(Program::read_retained_snapshot(host, &mut memory, decoder)).await?;
            let module = code.options().goal == Goal::Module;
            let meta = schema.read_meta(decoder, module)?;
            if module {
                expected = expected
                    .checked_sub(1)
                    .ok_or(SnapshotRecordError::Usage(Resource::Modules))?;
            }
            guard.keep();
            memory.reclaim_storage(code.byte_len())?;
            *slot = ProgramSlot {
                code: Some(code),
                meta,
            };
        }
        if expected != 0 {
            return Err(SnapshotRecordError::Usage(Resource::Modules).into());
        }
        memory.check(host)?;
        memory.keep();
        modules.keep();
        Ok(Self { slots, count })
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

/// The owned program is private so the host can initialize empty slots
/// without being able to construct an executable from unverified data.
pub struct ProgramSlot<B> {
    code: Option<Program<B>>,
    meta: Option<ObjectId>,
}

impl<B> Default for ProgramSlot<B> {
    fn default() -> Self {
        Self {
            code: None,
            meta: None,
        }
    }
}

/// The code ID is always the row index. Module accounting began within
/// realm v2 and module metadata first appeared in v8.
#[derive(Clone, Copy)]
enum SlotSchema {
    Scripts,
    Modules,
    ImportMeta,
}

impl SlotSchema {
    const UNCOUNTED: MigrationError = MigrationError::Record {
        section: Section::Programs,
        at: 432,
        issue: MigrationIssue::WriterMismatch,
    };

    const fn for_origin(origin: SnapshotOrigin, modules: usize) -> Result<Self, MigrationError> {
        use SnapshotVersion::{V1, V2, V3, V4, V5, V8, V9, V11, V12};

        match origin.version() {
            V1 => Err(MigrationError::Incompatible {
                section: Section::Programs,
                from: V1,
            }),
            V2 => {
                let Some(writer) = origin.key() else {
                    return Err(MigrationError::UnknownWriter);
                };
                match (writer.anchor(), writer.ordinal()) {
                    (SnapshotAnchor::Original, 314..=431) => {
                        if modules != 0 {
                            return Err(Self::UNCOUNTED);
                        }
                        Ok(Self::Scripts)
                    }
                    (SnapshotAnchor::Original, 432..=450) => Ok(Self::Modules),
                    _ => Err(MigrationError::UnknownWriter),
                }
            }
            V3 | V4 | V5 => Ok(Self::Modules),
            V8 | V9 | V11 | V12 => Ok(Self::ImportMeta),
        }
    }

    fn read_meta<H, R>(
        mut self,
        decoder: &mut Decoder<'_, H, R>,
        module: bool,
    ) -> Result<Option<ObjectId>, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        let meta = if matches!(self, Self::ImportMeta) && module && decoder.flag()? {
            Some(ObjectId::new(decoder.u32()?))
        } else {
            None
        };
        loop {
            self = match self {
                Self::Scripts => {
                    decoder.work(1)?;
                    if module {
                        return Err(Self::UNCOUNTED.into());
                    }
                    Self::Modules
                }
                Self::Modules => {
                    // Before v8 no module could have initialized an
                    // import.meta object. Preserve this uninitialized state.
                    decoder.work(1)?;
                    Self::ImportMeta
                }
                Self::ImportMeta => return Ok(meta),
            };
        }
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
