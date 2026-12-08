//! Realm-independent ECMAScript bytecode and its structural verifier.
#![no_std]

use core::convert::Infallible;
use core::future::Future;
use core::marker::PhantomData;
use core::num::NonZeroU32;
use core::ops::Range;
use core::pin::pin;

use jillclimb_image_snapshot::{Claim, Framing, Header};
use jillclimb_patches::{PendingWrites, RecordWrites, Site};
use jillclimb_policy::{Budget, Fault, Host, Limit, Reservation, Resource, Stop};
use jillclimb_records::Encoding;
use jillclimb_sections::Image;
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError};
use jillclimb_validation::verify;

pub use jillclimb_code_history::{
    BYTECODE_VERSION, CodeMigrationError, CodeRecord, Step as CodeStep, Upgrade as CodeUpgrade,
};
pub use jillclimb_errors::BytecodeError;
pub use jillclimb_flow::VerificationSlot;
pub use jillclimb_patches::Forward;
pub use jillclimb_records::{
    BinaryOp, CallKind, Condition, Constant, ConstantId, Cursor, Declaration, Function, FunctionId,
    FunctionKind, ImportPhase, Instruction, Limbs, MethodKind, ModuleEntry, ModuleEntryId,
    PrivateMethodKind, Register, Target, Text, UnaryOp,
};
pub use jillclimb_regexp_host::{PatternHost, PatternSlot};
pub use jillclimb_sections::{CompileOptions, Goal, Layout, Sections};
pub use jillclimb_validation::accepts_private_method;

/// The two slice views must refer to the same exclusively owned, stable bytes.
/// Dropping the buffer or a pending allocation must release its reservation.
pub trait CodeHost: PatternHost {
    type BytecodeBuffer: AsRef<[u8]> + AsMut<[u8]> + Send + Sync;
    type VerificationSlots: AsRef<[VerificationSlot]> + AsMut<[VerificationSlot]> + Send;

    fn bytecode_buffer(
        &self,
        bytes: usize,
    ) -> impl Future<Output = Result<Self::BytecodeBuffer, Self::Error>> + Send;

    /// Temporary worklist for scope and reachability checks. Compilation
    /// can omit this allocation when every instruction preserves depth zero.
    fn verification_slots(
        &self,
        count: usize,
    ) -> impl Future<Output = Result<Self::VerificationSlots, Self::Error>> + Send;
}

/// An immutable, structurally verified program. Only the verifier can create one.
pub struct Program<B> {
    buffer: B,
    image: Image,
    options: CompileOptions,
    highest_handler_end: Target,
}

impl<B: AsRef<[u8]>> Program<B> {
    /// Recheck per-program limits in the executing realm. Cached code carries
    /// neither a policy nor a balance of spendable resources.
    pub fn admit<H>(&self, host: &H, budget: &mut Budget) -> Result<(), Fault<H::Error>>
    where
        H: Host,
    {
        admit(host, budget, &self.image, self.verify_work())
    }

    /// Emit versioned, immutable code with its compilation goal and source.
    pub fn write_snapshot<H, W>(
        &self,
        encoder: &mut Encoder<'_, H, W>,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        H: Host,
        W: jillclimb_snapshot::Writer,
    {
        jillclimb_image_snapshot::write(
            encoder,
            BYTECODE_VERSION,
            self.options,
            &self.image,
            self.buffer.as_ref(),
        )
    }

    /// Read a standalone code image in an embedder-selected envelope.
    /// The embedder authenticates the image and its compilation identity.
    pub fn read_snapshot<'a, H, R>(
        host: &H,
        budget: &'a mut Budget,
        decoder: &mut Decoder<'_, H, R>,
    ) -> impl Future<Output = Result<(Self, Reservation<'a>), SnapshotError<H::Error, R::Error>>>
    where
        H: CodeHost<BytecodeBuffer = B>,
        B: AsMut<[u8]>,
        R: Reader,
    {
        Self::read_image(host, budget, decoder, Framing::Standalone)
    }

    /// Require the code version and tags issued by the authenticated
    /// realm writer. A current checkpoint admits only current images.
    pub fn read_retained_snapshot<'a, H, R>(
        host: &H,
        budget: &'a mut Budget,
        decoder: &mut Decoder<'_, H, R>,
    ) -> impl Future<Output = Result<(Self, Reservation<'a>), SnapshotError<H::Error, R::Error>>>
    where
        H: CodeHost<BytecodeBuffer = B>,
        B: AsMut<[u8]>,
        R: Reader,
    {
        Self::read_image(host, budget, decoder, Framing::Retained)
    }

    async fn read_image<'a, H, R>(
        host: &H,
        budget: &'a mut Budget,
        decoder: &mut Decoder<'_, H, R>,
        framing: Framing,
    ) -> Result<(Self, Reservation<'a>), SnapshotError<H::Error, R::Error>>
    where
        H: CodeHost<BytecodeBuffer = B>,
        B: AsMut<[u8]>,
        R: Reader,
    {
        let header = Header::read(decoder, framing)?;
        admit_packed(host, budget, decoder, &header)?;
        let bytes = header.image.bytes;
        let (mut buffer, mut memory) =
            pin!(budget.storage(host, bytes, || host.bytecode_buffer(bytes))).await?;
        // Keep one storage view from loading through final verification.
        let payload = buffer.as_mut();
        header.read_payload(host, &mut memory, decoder, payload)?;
        let claim = header.claim();
        let epoch = header.epoch();
        // A historical image can claim all current verifier phases
        // and still owe work to recover catch and declaration roles.
        let extra = if header.upgrade.steps().is_empty() {
            None
        } else {
            Some(decoder.defer_work()?)
        };
        let (mut verification, bound) = header.verifier(host, &memory, extra.as_ref())?;
        let options = header.options;
        let mut image = header.image;
        match jillclimb_context_upgrade::migrate::<H, SnapshotError<H::Error, R::Error>>(
            host,
            &mut verification,
            &image,
            options,
            payload,
            header.upgrade,
            epoch,
        ) {
            Err(SnapshotError::Fault(Fault::Exhausted(Resource::VerifyWork))) => {
                return Err(bound.exhausted().into());
            }
            Err(error) => return Err(error),
            Ok(()) => {}
        }
        let highest_handler_end = match pin!(verify_image(
            host,
            &mut verification,
            &mut image,
            payload,
            options,
            claim,
        ))
        .await
        {
            Err(Fault::Exhausted(Resource::VerifyWork)) => {
                return Err(bound.exhausted().into());
            }
            Err(error) => return Err(error.into()),
            Ok(end) => end,
        };
        if matches!(claim, Claim::Current) && image.work != header.work {
            return Err(Fault::Bytecode(BytecodeError::WorkMismatch).into());
        }
        if let Some(work) = extra {
            let verified = verification.used(Resource::VerifyWork);
            let Some(additional) = verified.checked_sub(header.work) else {
                return Err(Fault::Bytecode(BytecodeError::WorkMismatch).into());
            };
            work.complete(additional)?;
        }
        confirm_view(
            host,
            &mut memory,
            core::ptr::from_ref(payload),
            buffer.as_ref(),
        )?;
        Ok((
            Self {
                buffer,
                image,
                options,
                highest_handler_end,
            },
            memory,
        ))
    }

    /// Derive the lexical depth at a reachable instruction in verified
    /// code. The caller checks the frame's function, site and actual scopes.
    /// No result from the snapshot or an instance cache is trusted here.
    pub async fn snapshot_depth<H, R>(
        &self,
        host: &H,
        budget: &mut Budget,
        input: &mut Decoder<'_, H, R>,
        pc: Target,
    ) -> Result<u32, SnapshotError<H::Error, R::Error>>
    where
        B: Sync,
        H: CodeHost,
        R: Reader,
    {
        budget.check(host)?;
        let count = usize::try_from(self.image.layout.instructions).map_err(|_| Fault::Overflow)?;
        let at = usize::try_from(pc.0).map_err(|_| SnapshotError::Invalid)?;
        if at >= count {
            return Err(SnapshotError::Invalid);
        }
        input.work(count)?;
        let (mut slots, mut scratch) = budget
            .storage(host, count, || host.verification_slots(count))
            .await?;
        let depth = jillclimb_flow::depth(
            &self.image,
            self.bytes().ok_or(Fault::Capacity)?,
            slots.as_mut(),
            at,
            |units| input.work(units),
        );
        drop(slots);
        input.after_cleanup(scratch.poll(host))?;
        depth?.ok_or(SnapshotError::Invalid)
    }

    /// Uniform view for frames executing borrowed or realm-retained code.
    pub fn borrowed(&self) -> Option<Program<&[u8]>> {
        Some(Program {
            buffer: self.bytes()?,
            image: self.image,
            options: self.options,
            highest_handler_end: self.highest_handler_end,
        })
    }

    /// Retain a verified body for closures using this realm's storage.
    /// Transfer the live memory charge only when the realm commits retention.
    pub async fn duplicate<'a, H>(
        &self,
        host: &H,
        budget: &'a mut Budget,
    ) -> Result<(Program<H::BytecodeBuffer>, Reservation<'a>), Fault<H::Error>>
    where
        B: Sync,
        H: CodeHost,
    {
        self.admit(host, budget)?;
        let bytes = self.byte_len();
        budget.charge(host, Resource::Fuel, bytes)?;
        let (mut buffer, mut guard) = budget
            .storage(host, bytes, || host.bytecode_buffer(bytes))
            .await?;
        let original = self.bytes().ok_or(Fault::Capacity)?;
        let payload = buffer.as_mut();
        copy_bytes(host, &mut guard, payload, original)?;
        confirm_view(
            host,
            &mut guard,
            core::ptr::from_ref(payload),
            buffer.as_ref(),
        )?;
        let program = Program {
            buffer,
            image: self.image,
            options: self.options,
            highest_handler_end: self.highest_handler_end,
        };
        Ok((program, guard))
    }

    pub const fn layout(&self) -> Layout {
        self.image.layout
    }

    pub const fn options(&self) -> CompileOptions {
        self.options
    }

    pub const fn byte_len(&self) -> usize {
        self.image.bytes
    }

    pub const fn source_len(&self) -> usize {
        self.image.source
    }

    pub const fn sections(&self) -> Sections {
        self.image.sections
    }

    pub const fn verify_work(&self) -> usize {
        self.image.work
    }

    /// No handler covers its own target or a later instruction. A positive
    /// answer still requires a search within the current function's bounds.
    pub const fn may_have_handler(&self, at: Target) -> bool {
        at.0 < self.highest_handler_end.0
    }

    fn bytes(&self) -> Option<&[u8]> {
        self.image.view(self.buffer.as_ref())
    }

    pub fn source_bytes(&self) -> Option<&[u8]> {
        self.bytes()?.get(..self.source_len())
    }

    pub fn source(&self) -> Option<&str> {
        str::from_utf8(self.source_bytes()?).ok()
    }

    /// Decoded UTF-16, preserving unpaired surrogates. Charge guest work
    /// for iteration and materialization in the running realm.
    pub fn text(&self, text: Text) -> Option<impl ExactSizeIterator<Item = u16> + Clone + '_> {
        let bytes = self.bytes()?.get(self.image.text(text)?)?;
        Some(
            bytes
                .as_chunks::<2>()
                .0
                .iter()
                .copied()
                .map(u16::from_le_bytes),
        )
    }

    /// Canonical nonnegative magnitude, least-significant limb first.
    pub fn limbs(&self, limbs: Limbs) -> Option<impl ExactSizeIterator<Item = u32> + Clone + '_> {
        let bytes = self.bytes()?.get(self.image.limbs(limbs)?)?;
        Some(
            bytes
                .as_chunks::<4>()
                .0
                .iter()
                .copied()
                .map(u32::from_le_bytes),
        )
    }

    pub fn constant(&self, id: ConstantId) -> Option<Constant> {
        let slot = self.image.constant(id)?;
        Constant::decode(self.bytes()?.get(slot)?)
    }

    pub fn module_entry(&self, id: ModuleEntryId) -> Option<ModuleEntry> {
        let slot = self.image.module_entry(id)?;
        ModuleEntry::decode(self.bytes()?.get(slot)?)
    }

    pub fn function(&self, id: FunctionId) -> Option<Function> {
        let slot = self.image.function(id)?;
        Function::decode(self.bytes()?.get(slot)?)
    }

    /// The top-level body comes first, then one disjoint region per function.
    pub fn bounds(&self, function: Option<FunctionId>) -> Option<Range<Target>> {
        let (start, next) = match function {
            None => (Target(0), 0),
            Some(id) => (self.function(id)?.entry, id.0.checked_add(1)?),
        };
        let end = if next == self.sections().functions {
            Target(self.layout().instructions)
        } else {
            self.function(FunctionId(next))?.entry
        };
        Some(start..end)
    }

    pub fn instruction(&self, target: Target) -> Option<Instruction> {
        let slot = self.image.instruction(target)?;
        Instruction::decode(self.bytes()?.get(slot)?)
    }
}

impl Program<&[u8]> {
    /// Check the entire verified image before reusing a loaded module.
    /// A cache can contain different instructions for the same source.
    pub fn identical<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        other: &Program<&[u8]>,
    ) -> Result<bool, Fault<H::Error>>
    where
        H: Host,
    {
        budget.charge(host, Resource::Fuel, 1)?;
        if self.options != other.options
            || self.layout() != other.layout()
            || self.sections() != other.sections()
            || self.source_len() != other.source_len()
            || self.buffer.len() != other.buffer.len()
        {
            return Ok(false);
        }
        for (left, right) in self.buffer.chunks(256).zip(other.buffer.chunks(256)) {
            budget.charge(host, Resource::Fuel, left.len())?;
            if left != right {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

/// A fixed-size emission pass. It never exposes partially written code.
pub struct Builder<H: CodeHost> {
    image: Image,
    buffer: H::BytecodeBuffer,
    options: CompileOptions,
    functions: u32,
    module_entries: u32,
    units: u32,
    constants: u32,
    instructions: u32,
    pending: u32,
}

impl<H: CodeHost> Builder<H> {
    /// Lowering's last allocation, after its sizing pass. The source limit was
    /// charged by the parser. Importers must charge it themselves.
    pub async fn new<'a>(
        host: &H,
        budget: &'a mut Budget,
        source: &str,
        options: CompileOptions,
        layout: Layout,
    ) -> Result<(Self, Reservation<'a>), Fault<H::Error>> {
        Self::with_sections(host, budget, source, options, layout, Sections::default()).await
    }

    pub async fn with_text<'a>(
        host: &H,
        budget: &'a mut Budget,
        source: &str,
        options: CompileOptions,
        layout: Layout,
        units: u32,
    ) -> Result<(Self, Reservation<'a>), Fault<H::Error>> {
        let sections = Sections {
            text_units: units,
            ..Sections::default()
        };
        Self::with_sections(host, budget, source, options, layout, sections).await
    }

    pub async fn with_sections<'a>(
        host: &H,
        budget: &'a mut Budget,
        source: &str,
        options: CompileOptions,
        layout: Layout,
        sections: Sections,
    ) -> Result<(Self, Reservation<'a>), Fault<H::Error>> {
        let image = match Self::plan(host, budget, source.len(), options.goal, layout, sections) {
            Ok(image) => image,
            Err(error) => return Err(error.widen()),
        };
        let (mut buffer, mut budget) = budget
            .storage(host, image.bytes, || host.bytecode_buffer(image.bytes))
            .await?;
        let Some(bytes) = image.view_mut(buffer.as_mut()) else {
            return Err(Fault::Capacity);
        };
        let Some(dest) = bytes.get_mut(..image.source) else {
            return Err(Fault::Bytecode(BytecodeError::Layout));
        };
        copy_bytes(host, &mut budget, dest, source.as_bytes())?;
        let builder = Self {
            image,
            buffer,
            options,
            functions: 0,
            module_entries: 0,
            units: 0,
            constants: 0,
            instructions: 0,
            pending: 0,
        };
        Ok((builder, budget))
    }

    /// Charge the complete image before requesting storage. These synchronous
    /// checks cannot return a host payload.
    fn plan(
        host: &H,
        budget: &mut Budget,
        source: usize,
        goal: Goal,
        layout: Layout,
        sections: Sections,
    ) -> Result<Image, Fault<Infallible>> {
        budget.poll(host).map_err(Stop::fault)?;
        let image = Image::new(source, layout, sections).ok_or(Fault::Overflow)?;
        if !image.valid_for(goal) {
            return Err(Fault::Bytecode(BytecodeError::Layout));
        }
        budget
            .spend(host, Resource::BytecodeBytes, image.bytes)
            .map_err(Stop::fault)?;
        budget
            .spend(host, Resource::VerifyWork, image.work)
            .map_err(Stop::fault)?;
        Ok(image)
    }

    fn slot(&mut self, range: Range<usize>) -> Result<&mut [u8], Fault<Infallible>> {
        self.image
            .view_mut(self.buffer.as_mut())
            .ok_or(Fault::Capacity)?
            .get_mut(range)
            .ok_or(Fault::Bytecode(BytecodeError::Layout))
    }

    fn store(
        &mut self,
        range: Option<Range<usize>>,
        index: u32,
        record: impl Encoding,
    ) -> Result<u32, Fault<Infallible>> {
        let bytes = self.slot(range.ok_or(Fault::Bytecode(BytecodeError::Layout))?)?;
        record
            .encode(bytes)
            .ok_or(Fault::Bytecode(BytecodeError::Encoding))?;
        index.checked_add(1).ok_or(Fault::Overflow)
    }

    pub fn unit(&mut self, unit: u16) -> Result<(), Fault<H::Error>> {
        self.write_unit(unit).map_err(Fault::widen)
    }

    /// Emit a magnitude directly into its planned reservation. Initialize the
    /// whole span so padding exported in the pool never exposes stale bytes.
    pub fn limbs(
        &mut self,
        host: &H,
        budget: &mut Budget,
        capacity: u32,
        write: impl FnOnce(&mut [u8], &mut Budget) -> Result<usize, Fault<H::Error>>,
    ) -> Result<Limbs, Fault<H::Error>> {
        self.write_limbs(host, budget, capacity, write)
    }

    /// The accounting and initialization steps cannot return a host error.
    fn limb_storage(
        &mut self,
        host: &H,
        budget: &mut Budget,
        capacity: u32,
    ) -> Result<(u32, &mut [u8]), Fault<Infallible>> {
        let start = self.units;
        let units = capacity.checked_mul(2).ok_or(Fault::Overflow)?;
        let end = start.checked_add(units).ok_or(Fault::Overflow)?;
        let slot = self
            .image
            .text(Text { start, len: units })
            .ok_or(Fault::Bytecode(BytecodeError::Layout))?;
        budget
            .spend(
                host,
                Resource::CompileWork,
                usize::try_from(capacity).map_err(|_| Fault::Overflow)?,
            )
            .map_err(Stop::fault)?;
        let bytes = self.slot(slot)?;
        for chunk in bytes.chunks_mut(1024) {
            budget.poll(host).map_err(Stop::fault)?;
            chunk.fill(0);
        }
        Ok((end, bytes))
    }

    pub fn constant(&mut self, value: Constant) -> Result<ConstantId, Fault<H::Error>> {
        self.write_constant(value).map_err(Fault::widen)
    }

    pub fn module_entry(&mut self, value: ModuleEntry) -> Result<ModuleEntryId, Fault<H::Error>> {
        self.write_module_entry(value).map_err(Fault::widen)
    }

    pub fn function(&mut self, value: Function) -> Result<FunctionId, Fault<H::Error>> {
        self.write_function(value).map_err(Fault::widen)
    }

    pub const fn current(&self) -> Target {
        Target(self.instructions)
    }

    pub fn emit(&mut self, instruction: Instruction) -> Result<Target, Fault<H::Error>> {
        self.write_instruction(instruction).map_err(Fault::widen)
    }

    /// Open an exclusive, synchronous scope for forward instructions.
    /// The callback can hold multiple patches and resolve them in any order.
    /// Its result cannot contain this writer or any patch it issued.
    pub fn writer<R>(&mut self, write: impl for<'id> FnOnce(Writer<'id, H>) -> R) -> R {
        write(Writer {
            builder: self,
            scope: PhantomData,
        })
    }

    /// Verify the entire final image, including unreachable instructions.
    pub fn finish(
        self,
        host: &H,
        budget: &mut Budget,
    ) -> impl Future<Output = Result<Program<H::BytecodeBuffer>, Fault<H::Error>>> {
        self.finish_with(host, budget, |_, _, _, _| Ok(()))
    }

    /// Finish a cache stream after admission of every original record.
    /// Contextual upgrades and verification borrow the same complete view.
    /// A failure or cancellation drops the entire unpublished builder.
    pub fn finish_cache<E>(
        self,
        host: &H,
        budget: &mut Budget,
        upgrade: CodeUpgrade,
    ) -> impl Future<Output = Result<Program<H::BytecodeBuffer>, E>>
    where
        E: From<Fault<H::Error>> + From<CodeMigrationError>,
    {
        self.finish_with(host, budget, move |budget, image, options, bytes| {
            jillclimb_context_upgrade::migrate(host, budget, image, options, bytes, upgrade, None)
        })
    }

    async fn finish_with<E>(
        mut self,
        host: &H,
        budget: &mut Budget,
        prepare: impl FnOnce(&mut Budget, &Image, CompileOptions, &mut [u8]) -> Result<(), E>,
    ) -> Result<Program<H::BytecodeBuffer>, E>
    where
        E: From<Fault<H::Error>>,
    {
        budget.check(host)?;
        let layout = self.image.layout;
        if self.units != self.image.sections.text_units
            || self.functions != self.image.sections.functions
            || self.module_entries != self.image.sections.module_entries
            || self.constants != layout.constants
            || self.instructions != layout.instructions
            || self.pending != 0
        {
            return Err(Fault::Bytecode(BytecodeError::Incomplete).into());
        }
        let mut image = self.image;
        let payload = self.buffer.as_mut();
        prepare(budget, &image, self.options, payload)?;
        let highest_handler_end = pin!(verify_image(
            host,
            budget,
            &mut image,
            payload,
            self.options,
            Claim::Current,
        ))
        .await?;
        confirm_view(
            host,
            budget,
            core::ptr::from_ref(payload),
            self.buffer.as_ref(),
        )?;
        Ok(Program {
            image,
            buffer: self.buffer,
            options: self.options,
            highest_handler_end,
        })
    }
}

impl<H: CodeHost> RecordWrites for Builder<H> {
    type Host = H;

    fn write_unit(&mut self, unit: u16) -> Result<(), Fault<Infallible>> {
        let range = self.image.text(Text {
            start: self.units,
            len: 1,
        });
        let out = self.slot(range.ok_or(Fault::Bytecode(BytecodeError::Layout))?)?;
        *out.first_chunk_mut()
            .ok_or(Fault::Bytecode(BytecodeError::Layout))? = unit.to_le_bytes();
        self.units = self.units.checked_add(1).ok_or(Fault::Overflow)?;
        Ok(())
    }

    fn write_limbs<E>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        capacity: u32,
        write: impl FnOnce(&mut [u8], &mut Budget) -> Result<usize, Fault<E>>,
    ) -> Result<Limbs, Fault<E>> {
        let start = self.units;
        let (end, bytes) = match self.limb_storage(host, budget, capacity) {
            Ok(storage) => storage,
            Err(error) => return Err(error.widen()),
        };
        // Return the callback's fault directly to avoid another wide temporary.
        match write(bytes, budget) {
            Err(error) => Err(error),
            Ok(count) => {
                let Ok(len) = u32::try_from(count) else {
                    return Err(Fault::Overflow);
                };
                if let Err(stop) = budget.poll(host) {
                    return Err(stop.fault());
                }
                if len > capacity {
                    return Err(Fault::Bytecode(BytecodeError::Constant));
                }
                self.units = end;
                Ok(Limbs { start, len })
            }
        }
    }

    fn write_constant(&mut self, value: Constant) -> Result<ConstantId, Fault<Infallible>> {
        let id = ConstantId(self.constants);
        self.constants = self.store(self.image.constant(id), id.0, value)?;
        Ok(id)
    }

    fn write_module_entry(
        &mut self,
        value: ModuleEntry,
    ) -> Result<ModuleEntryId, Fault<Infallible>> {
        let id = ModuleEntryId(self.module_entries);
        self.module_entries = self.store(self.image.module_entry(id), id.0, value)?;
        Ok(id)
    }

    fn write_function(&mut self, value: Function) -> Result<FunctionId, Fault<Infallible>> {
        let id = FunctionId(self.functions);
        self.functions = self.store(self.image.function(id), id.0, value)?;
        Ok(id)
    }

    fn write_instruction(&mut self, instruction: Instruction) -> Result<Target, Fault<Infallible>> {
        let target = self.current();
        self.instructions = self.store(self.image.instruction(target), target.0, instruction)?;
        Ok(target)
    }
}

impl<H: CodeHost> PendingWrites for Builder<H> {
    type Error = Fault<Infallible>;

    fn reserve(&mut self, forward: Forward) -> Result<NonZeroU32, Self::Error> {
        let pending = self.pending.checked_add(1).ok_or(Fault::Overflow)?;
        self.write_instruction(forward.to(Target(u32::MAX)))?;
        self.pending = pending;
        NonZeroU32::new(self.instructions).ok_or(Fault::Overflow)
    }

    fn resolve(&mut self, site: Site, forward: Forward, to: Target) -> Result<(), Self::Error> {
        if to.0 >= self.image.layout.instructions {
            return Err(Fault::Bytecode(BytecodeError::ControlFlow));
        }
        let stale = || Fault::Bytecode(BytecodeError::StalePatch);
        let pending = self.pending.checked_sub(1).ok_or_else(stale)?;
        if site.target().0 >= self.instructions {
            return Err(stale());
        }
        let range = self.image.instruction(site.target()).ok_or_else(stale)?;
        let bytes = self.slot(range)?;
        // Compare and overwrite within one checked mutable view. This also
        // detects changed opcodes, operands and padding without decoding.
        let mut expected = [0; jillclimb_records::INSTRUCTION_BYTES];
        forward
            .to(Target(u32::MAX))
            .encode(&mut expected)
            .ok_or(Fault::Bytecode(BytecodeError::Encoding))?;
        if bytes != expected {
            return Err(stale());
        }
        forward
            .to(to)
            .encode(bytes)
            .ok_or(Fault::Bytecode(BytecodeError::Encoding))?;
        self.pending = pending;
        Ok(())
    }
}

// Using 'id in both argument and return positions makes it invariant.
// Neither a writer nor a patch can shorten its scope to match another one.
type Scope<'id> = PhantomData<fn(&'id ()) -> &'id ()>;

/// Exclusive access to instructions during one call to [`Builder::writer`].
pub struct Writer<'id, H: CodeHost> {
    builder: &'id mut Builder<H>,
    scope: Scope<'id>,
}

impl<'id, H: CodeHost> Writer<'id, H> {
    pub const fn current(&self) -> Target {
        self.builder.current()
    }

    pub fn emit(&mut self, instruction: Instruction) -> Result<Target, Fault<H::Error>> {
        self.builder.emit(instruction)
    }

    pub fn forward(&mut self, instruction: Forward) -> Result<Patch<'id>, Fault<H::Error>> {
        let site = match Site::open(self.builder, instruction) {
            Ok(site) => site,
            Err(error) => return Err(error.widen()),
        };
        Ok(Patch {
            scope: self.scope,
            site,
            instruction,
        })
    }

    /// Recheck the reserved bytes in the view being written. A failed write
    /// leaves the instruction pending and prevents publication.
    pub fn patch(&mut self, patch: Patch<'id>, to: Target) -> Result<(), Fault<H::Error>> {
        let (site, edge) = patch.into_parts();
        self.builder.resolve(site, edge, to).map_err(Fault::widen)
    }
}

/// Only the issuing writer can resolve this forward instruction.
#[must_use = "unresolved patches prevent the builder from finishing"]
pub struct Patch<'id> {
    scope: Scope<'id>,
    site: Site,
    instruction: Forward,
}

impl Patch<'_> {
    pub const fn target(&self) -> Target {
        self.site.target()
    }

    const fn into_parts(self) -> (Site, Forward) {
        (self.site, self.instruction)
    }
}

async fn verify_image<H>(
    host: &H,
    budget: &mut Budget,
    image: &mut Image,
    bytes: &[u8],
    options: CompileOptions,
    claim: Claim,
) -> Result<Target, Fault<H::Error>>
where
    H: CodeHost,
{
    // Charges for migration or earlier programs do not belong to this
    // image. Its historical claim covers the minimum and paid phases.
    let Some(prior) = budget.used(Resource::VerifyWork).checked_sub(image.work) else {
        return Err(Fault::Bytecode(BytecodeError::WorkMismatch));
    };
    let Some(bytes) = image.view(bytes) else {
        return Err(Fault::Capacity);
    };
    let analysis = match verify(image, host, budget, bytes, options) {
        Ok(analysis) => analysis,
        Err(error) => return Err(error.widen()),
    };
    if let Claim::Records(expected) = claim
        && budget.used(Resource::VerifyWork).checked_sub(prior) != Some(expected)
    {
        return Err(Fault::Bytecode(BytecodeError::WorkMismatch));
    }
    if analysis.depths {
        let Ok(count) = usize::try_from(image.layout.instructions) else {
            return Err(Fault::Overflow);
        };
        if let Err(stop) = budget.spend(host, Resource::VerifyWork, count) {
            return Err(stop.fault());
        }
        let (mut slots, mut scratch) =
            pin!(budget.storage(host, count, || host.verification_slots(count))).await?;
        let result = jillclimb_flow::verify(host, &mut scratch, image, bytes, slots.as_mut());
        drop(slots);
        if let Err(stop) = scratch.poll(host) {
            return Err(stop.fault());
        }
        if let Err(error) = result {
            return Err(error.widen());
        }
    }
    if let Claim::Scopes(expected) = claim
        && budget.used(Resource::VerifyWork).checked_sub(prior) != Some(expected)
    {
        return Err(Fault::Bytecode(BytecodeError::WorkMismatch));
    }
    if let Some(maximum) = analysis.pattern_units {
        pin!(jillclimb_pattern_verify::check(
            host, budget, image, bytes, maximum
        ))
        .await?;
    }
    let Some(work) = budget.used(Resource::VerifyWork).checked_sub(prior) else {
        return Err(Fault::Bytecode(BytecodeError::WorkMismatch));
    };
    image.work = work;
    Ok(Target(analysis.highest_handler_end))
}

fn admit<H>(
    host: &H,
    budget: &mut Budget,
    image: &Image,
    work: usize,
) -> Result<(), Fault<H::Error>>
where
    H: Host,
{
    budget.check(host)?;
    for (resource, size) in [
        (Resource::SourceBytes, image.source),
        (Resource::BytecodeBytes, image.bytes),
        (Resource::VerifyWork, work),
    ] {
        if let Limit::Finite(limit) = budget.policy().limit(resource)
            && size > limit
        {
            return Err(Fault::Exhausted(resource));
        }
    }
    Ok(())
}

/// Charge the snapshot and admit the image before requesting storage.
/// Keep synchronous error conversions out of the reader's poll frame.
fn admit_packed<H, R>(
    host: &H,
    budget: &mut Budget,
    decoder: &mut Decoder<'_, H, R>,
    header: &Header,
) -> Result<(), SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    let prepaid = header.prepaid()?;
    admit(host, budget, &header.image, prepaid)?;
    let bytes = header.image.bytes;
    if Limit::Finite(bytes) > budget.policy().limit(Resource::ImportBytes) {
        return Err(Fault::Exhausted(Resource::ImportBytes).into());
    }
    decoder.require_bytes(budget, bytes, bytes)?;
    decoder.work(prepaid)?;
    decoder.work(header.image.source)
}

/// Compare both address and length before transferring verified bytes.
/// The pointer is used only for identity within this unmoved buffer.
fn confirm_view<H>(
    host: &H,
    budget: &mut Budget,
    checked: *const [u8],
    readable: &[u8],
) -> Result<(), Fault<H::Error>>
where
    H: Host,
{
    budget.check(host)?;
    if !core::ptr::eq(checked, readable) {
        return Err(Fault::Capacity);
    }
    Ok(())
}

fn copy_bytes<H>(
    host: &H,
    budget: &mut Budget,
    dest: &mut [u8],
    source: &[u8],
) -> Result<(), Fault<H::Error>>
where
    H: Host,
{
    if source.len() != dest.len() {
        return Err(Fault::Capacity);
    }
    for (part, original) in dest.chunks_mut(1024).zip(source.chunks(1024)) {
        budget.check(host)?;
        // The equality check also establishes identical final chunk lengths.
        part.copy_from_slice(original);
    }
    budget.check(host)
}
