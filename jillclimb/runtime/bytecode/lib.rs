//! Realm-independent ECMAScript bytecode and its structural verifier.
#![no_std]

use core::convert::Infallible;
use core::marker::PhantomData;
use core::num::NonZeroU32;
use core::ops::Range;
use core::pin::pin;

use jillclimb_image_snapshot::Header;
use jillclimb_patches::{PendingWrites, RecordWrites, Site};
use jillclimb_pattern_verify::LegacyWork;
use jillclimb_policy::{Budget, Cancellation, Fault, Host, Limit, Reservation, Resource, Stop};
use jillclimb_records::Encoding;
use jillclimb_sections::Image;
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError};
use jillclimb_utf16::EncodedUnits;
use jillclimb_validation::verify;

pub use jillclimb_errors::BytecodeError;
pub use jillclimb_flow::VerificationSlot;
pub use jillclimb_image_storage::{ImageAccess, ImageHost};
pub use jillclimb_patches::Forward;
pub use jillclimb_records::{
    BinaryOp, CallKind, Condition, Constant, ConstantId, Cursor, Declaration, Function, FunctionId,
    FunctionKind, FunctionShape, ImportPhase, Instruction, Limbs, MethodKind, ModuleEntry,
    ModuleEntryId, ObjectCheck, PrivateMethodKind, RecordLayout, Register, SelectorLayout, Target,
    Text, UnaryOp,
};
pub use jillclimb_regexp_host::{PatternAccess, PatternHost, PatternSlot};
pub use jillclimb_sections::{
    BYTECODE_VERSION, CompileOptions, Goal, Layout, OLDEST_BYTECODE_VERSION, Sections,
};
pub use jillclimb_utf16::{SourceEncoding, SourceText};
pub use jillclimb_validation::accepts_private_method;
pub use jillclimb_verification_storage::{VerificationAccess, VerificationHost};

// Paired bridge writers 8 and 9 used this exact installer. Its closures
// can still run after JS-only restore without a bridge grant.
const LEGACY_WASM_ADAPTER: &[u8] = include_bytes!("wasm_adapter_v9.raw.js");

/// Services needed to verify a complete, borrowed image.
pub trait CodeVerifier:
    VerificationAccess + PatternAccess<PatternError = Self::VerificationError>
{
}

impl<H> CodeVerifier for H where
    H: VerificationAccess
        + PatternAccess<PatternError = <H as VerificationAccess>::VerificationError>
{
}

/// Compilation and import both create and verify an image.
pub trait CodeHost: ImageAccess + CodeVerifier<VerificationError = Self::CodeError> {}

impl<H> CodeHost for H where
    H: ImageAccess + CodeVerifier<VerificationError = <H as ImageAccess>::CodeError>
{
}

/// Only the authenticated realm program table can identify host adapters.
/// Source and cache identity alone never confer this role.
#[derive(Clone, Copy)]
pub enum SnapshotOrigin {
    Guest,
    HostAdapter,
}

/// An immutable, structurally verified program. Only the verifier can create one.
pub struct Program<B> {
    buffer: B,
    image: Image,
    options: CompileOptions,
    highest_handler_end: Target,
}

impl<B: AsRef<[u8]>> Program<B> {
    /// Recheck the verification work ceiling in the executing realm. Cached code carries
    /// neither a policy nor a balance of spendable resources.
    pub fn admit<H>(&self, host: &H, budget: &mut Budget) -> Result<(), Fault<H::Error>>
    where
        H: Host,
    {
        self.admit_checked(host, budget).map_err(Fault::widen)
    }

    fn admit_checked(
        &self,
        host: &impl Cancellation,
        budget: &mut Budget,
    ) -> Result<(), Fault<Infallible>> {
        budget.poll(host).map_err(Stop::fault)?;
        if Limit::Finite(self.verify_work()) > budget.policy().limit(Resource::VerifyWork) {
            return Err(Fault::Exhausted(Resource::VerifyWork));
        }
        Ok(())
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
        jillclimb_image_snapshot::write(encoder, self.options, &self.image, self.buffer.as_ref())
    }

    /// Upgrade a saved code image, checking its size and every instruction.
    /// The embedder authenticates the image and its compilation identity.
    pub fn read_snapshot<'a, H, R>(
        host: &H,
        budget: &'a mut Budget,
        decoder: &mut Decoder<'_, H, R>,
    ) -> impl Future<Output = Result<(Self, Reservation<'a>), SnapshotError<H::Error, R::Error>>>
    where
        H: Host + CodeHost<BytecodeBuffer = B, CodeError = <H as Host>::Error>,
        B: AsMut<[u8]>,
        R: Reader,
    {
        Self::read_saved(host, budget, decoder, SnapshotOrigin::Guest)
    }

    /// Restore a retained program with provenance from the authenticated realm.
    pub async fn read_saved<'a, H, R>(
        host: &H,
        budget: &'a mut Budget,
        decoder: &mut Decoder<'_, H, R>,
        origin: SnapshotOrigin,
    ) -> Result<(Self, Reservation<'a>), SnapshotError<H::Error, R::Error>>
    where
        H: Host + CodeHost<BytecodeBuffer = B, CodeError = <H as Host>::Error>,
        B: AsMut<[u8]>,
        R: Reader,
    {
        let header = Header::read(decoder)?;
        budget.check(host)?;
        let bytes = header.image.bytes;
        decoder.require_memory(budget, bytes)?;
        let (mut buffer, mut memory) =
            pin!(jillclimb_image_storage::reserve(host, budget, bytes)).await?;
        // Keep one storage view from loading through final verification.
        let payload = buffer.as_mut();
        header.read_payload(host, &mut memory, decoder, payload)?;
        if header.upgrade.legacy_classes() {
            migrate_classes(host, &mut memory, &header.image, payload).map_err(Fault::widen)?;
        }
        if matches!(origin, SnapshotOrigin::HostAdapter) {
            migrate_adapter(&header, payload).ok_or(Fault::Bytecode(BytecodeError::Encoding))?;
        }
        let mut verification = header.verifier(host, &memory)?;
        let mut legacy = HistoricalWork::new(header.upgrade.legacy_costs().then_some(header.work));
        let options = header.options;
        let mut image = header.image;
        let highest_handler_end = match pin!(verify_image(
            host,
            &mut verification,
            &mut image,
            payload,
            options,
            &mut legacy,
        ))
        .await
        {
            Err(Fault::Exhausted(Resource::VerifyWork)) => {
                return Err(Fault::Bytecode(BytecodeError::WorkMismatch).into());
            }
            Err(error) => return Err(error.into()),
            Ok(end) => end,
        };
        let (early, late) = legacy.totals(image.work);
        if !header
            .upgrade
            .accepts_work(header.work, image.work, early, late)
        {
            return Err(Fault::Bytecode(BytecodeError::WorkMismatch).into());
        }
        confirm_view(
            host,
            &mut memory,
            core::ptr::from_ref(payload),
            buffer.as_ref(),
        )
        .map_err(Fault::widen)?;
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

    /// Query a single reachable PC in verified code. Realm restore uses
    /// `check_snapshot_frames` instead so sibling frames share the analysis.
    pub async fn snapshot_depth<H, R>(
        &self,
        host: &H,
        budget: &mut Budget,
        input: &mut Decoder<'_, H, R>,
        pc: Target,
    ) -> Result<u32, SnapshotError<H::Error, R::Error>>
    where
        B: Sync,
        H: Host + VerificationAccess<VerificationError = <H as Host>::Error>,
        R: Reader,
    {
        budget.check(host)?;
        if pc.0 >= self.image.layout.instructions {
            return Err(SnapshotError::Invalid);
        }
        let at = usize::try_from(pc.0).map_err(|_| SnapshotError::Invalid)?;
        pin!(self.check_snapshot_frames(host, budget, input, |_, slots| {
            slots
                .get(at)
                .and_then(|slot| slot.depth())
                .ok_or(SnapshotError::Invalid)
        }))
        .await
    }

    /// Check all parked frames in this image using one flow analysis.
    /// Never trust reachability or scope depths from the snapshot.
    pub async fn check_snapshot_frames<H, R, T>(
        &self,
        host: &H,
        budget: &mut Budget,
        input: &mut Decoder<'_, H, R>,
        check: impl FnOnce(
            &mut Decoder<'_, H, R>,
            &mut [VerificationSlot],
        ) -> Result<T, SnapshotError<H::Error, R::Error>>
        + Send,
    ) -> Result<T, SnapshotError<H::Error, R::Error>>
    where
        B: Sync,
        H: Host + VerificationAccess<VerificationError = <H as Host>::Error>,
        R: Reader,
    {
        budget.check(host)?;
        let count = usize::try_from(self.image.layout.instructions).map_err(|_| Fault::Overflow)?;
        input.check()?;
        let (mut slots, mut scratch) =
            pin!(jillclimb_verification_storage::reserve(host, budget, count)).await?;
        let bytes = self.bytes();
        scratch.check(host)?;
        let result = if let Some(bytes) = bytes {
            let view = slots.as_mut();
            scratch.check(host)?;
            jillclimb_flow::walk(&self.image, bytes, view, |_| input.check())
                .and_then(|()| check(input, view))
        } else {
            Err(SnapshotError::Fault(Fault::Capacity))
        };
        drop(slots);
        // Keep the first failure of either view while latching a cleanup stop.
        let cleanup = input.after_cleanup(scratch.poll(host));
        if !matches!(result, Err(SnapshotError::Fault(Fault::Capacity))) {
            cleanup?;
        }
        result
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
    ) -> Result<(Program<H::BytecodeBuffer>, Reservation<'a>), Fault<H::CodeError>>
    where
        B: Sync,
        H: ImageAccess,
    {
        self.admit_checked(host, budget).map_err(Fault::widen)?;
        let bytes = self.byte_len();
        budget.fuel(host, bytes).await.map_err(Stop::fault)?;
        let (mut buffer, mut guard) =
            pin!(jillclimb_image_storage::reserve(host, budget, bytes)).await?;
        let original = self.bytes().ok_or(Fault::Capacity)?;
        let payload = buffer.as_mut();
        copy_bytes(host, &mut guard, payload, original).map_err(Fault::widen)?;
        confirm_view(
            host,
            &mut guard,
            core::ptr::from_ref(payload),
            buffer.as_ref(),
        )
        .map_err(Fault::widen)?;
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

    /// Image size in bytes, including the source. To bound borrowed code,
    /// check this and [`Self::source_len`] before execution.
    pub const fn byte_len(&self) -> usize {
        self.image.bytes
    }

    /// Source size in bytes using the program's [`Self::source_encoding`].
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

    pub const fn source_encoding(&self) -> SourceEncoding {
        self.image.encoding
    }

    /// Stable byte offsets for function spans. Only use with `source_encoding`.
    pub fn encoded_source_bytes(&self) -> Option<&[u8]> {
        self.bytes()?.get(..self.source_len())
    }

    /// Exact UTF-8 source, when representable without interpreting markers.
    pub fn source_bytes(&self) -> Option<&[u8]> {
        match self.image.encoding {
            SourceEncoding::Utf8 => self.encoded_source_bytes(),
            SourceEncoding::Surrogates => None,
        }
    }

    /// Original source code units, including unpaired guest surrogates.
    pub fn source_units(&self) -> Option<impl Iterator<Item = u16> + Clone + '_> {
        let text = str::from_utf8(self.encoded_source_bytes()?).ok()?;
        Some(self.image.encoding.text(text).units())
    }

    pub fn source(&self) -> Option<&str> {
        str::from_utf8(self.source_bytes()?).ok()
    }

    /// Decoded UTF-16, preserving unpaired surrogates. Charge guest work
    /// for iteration and materialization in the running realm.
    pub fn text(
        &self,
        text: Text,
    ) -> Option<impl ExactSizeIterator<Item = u16> + DoubleEndedIterator + Clone + '_> {
        Some(self.literal(text)?.units())
    }

    /// Hold one checked view when two traversals must observe identical units.
    pub fn literal(&self, text: Text) -> Option<EncodedUnits<'_>> {
        let bytes = self.bytes()?.get(self.image.text(text)?)?;
        EncodedUnits::from_le_bytes(bytes)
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
            || self.source_encoding() != other.source_encoding()
            || self.buffer.len() != other.buffer.len()
        {
            return Ok(false);
        }
        let mut chunks = other.buffer.chunks(256);
        for left in self.buffer.chunks(256) {
            budget.charge(host, Resource::Fuel, left.len())?;
            if Some(left) != chunks.next() {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

/// A fixed-size emission pass. It never exposes partially written code.
pub struct Builder<H: ImageAccess> {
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

impl<H: ImageAccess> Builder<H> {
    /// Lowering's last allocation, after its sizing pass. The code host
    /// receives the full size before it commits storage.
    pub async fn new<'a>(
        host: &H,
        budget: &'a mut Budget,
        source: &str,
        options: CompileOptions,
        layout: Layout,
    ) -> Result<(Self, Reservation<'a>), Fault<H::CodeError>> {
        Self::with_sections(host, budget, source, options, layout, Sections::default()).await
    }

    pub async fn with_text<'a>(
        host: &H,
        budget: &'a mut Budget,
        source: &str,
        options: CompileOptions,
        layout: Layout,
        units: u32,
    ) -> Result<(Self, Reservation<'a>), Fault<H::CodeError>> {
        let sections = Sections {
            text_units: units,
            ..Sections::default()
        };
        Self::with_sections(host, budget, source, options, layout, sections).await
    }

    pub async fn with_sections<'a, 's>(
        host: &H,
        budget: &'a mut Budget,
        source: impl Into<SourceText<'s>> + Send,
        options: CompileOptions,
        layout: Layout,
        sections: Sections,
    ) -> Result<(Self, Reservation<'a>), Fault<H::CodeError>> {
        let text = source.into();
        let source = text.spelling;
        let mut image = match Self::plan(host, budget, source.len(), options.goal, layout, sections)
        {
            Ok(image) => image,
            Err(error) => return Err(error.widen()),
        };
        image.encoding = text.encoding;
        if !image.valid_for(options.goal) {
            return Err(Fault::Bytecode(BytecodeError::Layout));
        }
        let (mut buffer, mut budget) =
            pin!(jillclimb_image_storage::reserve(host, budget, image.bytes)).await?;
        let Some(bytes) = image.view_mut(buffer.as_mut()) else {
            return Err(Fault::Capacity);
        };
        let Some(dest) = bytes.get_mut(..image.source) else {
            return Err(Fault::Bytecode(BytecodeError::Layout));
        };
        copy_bytes(host, &mut budget, dest, source.as_bytes()).map_err(Fault::widen)?;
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

    pub fn unit(&mut self, unit: u16) -> Result<(), Fault<H::CodeError>> {
        self.write_unit(unit).map_err(Fault::widen)
    }

    /// Emit a magnitude directly into its planned reservation. Initialize the
    /// whole span so padding exported in the pool never exposes stale bytes.
    pub fn limbs(
        &mut self,
        host: &H,
        budget: &mut Budget,
        capacity: u32,
        write: impl FnOnce(&mut [u8], &mut Budget) -> Result<usize, Fault<H::CodeError>>,
    ) -> Result<Limbs, Fault<H::CodeError>> {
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

    pub fn constant(&mut self, value: Constant) -> Result<ConstantId, Fault<H::CodeError>> {
        self.write_constant(value).map_err(Fault::widen)
    }

    pub fn module_entry(
        &mut self,
        value: ModuleEntry,
    ) -> Result<ModuleEntryId, Fault<H::CodeError>> {
        self.write_module_entry(value).map_err(Fault::widen)
    }

    pub fn function(&mut self, value: Function) -> Result<FunctionId, Fault<H::CodeError>> {
        self.write_function(value).map_err(Fault::widen)
    }

    pub const fn current(&self) -> Target {
        Target(self.instructions)
    }

    pub fn emit(&mut self, instruction: Instruction) -> Result<Target, Fault<H::CodeError>> {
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

    /// Apply the same class migration as packed snapshots to a historical
    /// typed cache. The importer prepays one pass per step and instruction.
    pub fn migrate_classes(
        &mut self,
        host: &H,
        budget: &mut Budget,
    ) -> Result<(), Fault<H::CodeError>> {
        migrate_classes(host, budget, &self.image, self.buffer.as_mut()).map_err(Fault::widen)
    }

    /// Verify the entire final image, including unreachable instructions.
    pub async fn finish<V>(
        mut self,
        host: &V,
        budget: &mut Budget,
    ) -> Result<Program<H::BytecodeBuffer>, Fault<V::VerificationError>>
    where
        V: CodeVerifier,
    {
        budget.poll(host).map_err(Stop::fault)?;
        let layout = self.image.layout;
        if self.units != self.image.sections.text_units
            || self.functions != self.image.sections.functions
            || self.module_entries != self.image.sections.module_entries
            || self.constants != layout.constants
            || self.instructions != layout.instructions
            || self.pending != 0
        {
            return Err(Fault::Bytecode(BytecodeError::Incomplete));
        }
        let mut image = self.image;
        let payload = self.buffer.as_mut();
        let highest_handler_end = pin!(verify_image(
            host,
            budget,
            &mut image,
            payload,
            self.options,
            &mut HistoricalWork::new(None),
        ))
        .await?;
        confirm_view(
            host,
            budget,
            core::ptr::from_ref(payload),
            self.buffer.as_ref(),
        )
        .map_err(Fault::widen)?;
        Ok(Program {
            image,
            buffer: self.buffer,
            options: self.options,
            highest_handler_end,
        })
    }
}

impl<H: ImageAccess> RecordWrites for Builder<H> {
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

impl<H: ImageAccess> PendingWrites for Builder<H> {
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
pub struct Writer<'id, H: ImageAccess> {
    builder: &'id mut Builder<H>,
    scope: Scope<'id>,
}

impl<'id, H: ImageAccess> Writer<'id, H> {
    pub const fn current(&self) -> Target {
        self.builder.current()
    }

    pub fn emit(&mut self, instruction: Instruction) -> Result<Target, Fault<H::CodeError>> {
        self.builder.emit(instruction)
    }

    pub fn forward(&mut self, instruction: Forward) -> Result<Patch<'id>, Fault<H::CodeError>> {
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
    pub fn patch(&mut self, patch: Patch<'id>, to: Target) -> Result<(), Fault<H::CodeError>> {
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

/// Reconstruct the old charges from the indexed passes, not by repeating
/// quadratic scans. The verified program always retains the current cost.
struct HistoricalWork {
    patterns: Option<LegacyWork>,
    modules: Option<usize>,
    indexed_modules: usize,
}

impl HistoricalWork {
    fn new(saved: Option<usize>) -> Self {
        Self {
            patterns: saved.map(LegacyWork::new),
            modules: saved.map(|_| 0),
            indexed_modules: 0,
        }
    }

    fn link<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        image: &Image,
        bytes: &[u8],
        slots: &mut [VerificationSlot],
    ) -> Result<(), Fault<Infallible>>
    where
        H: Cancellation,
    {
        let before = budget.used(Resource::VerifyWork);
        jillclimb_module_rows::link(host, budget, image, bytes, slots, &mut self.modules)?;
        self.indexed_modules = budget
            .used(Resource::VerifyWork)
            .checked_sub(before)
            .ok_or(Fault::Overflow)?;
        Ok(())
    }

    fn totals(self, current: usize) -> (Option<usize>, Option<usize>) {
        let (Some(patterns), Some(modules)) = (self.patterns, self.modules) else {
            return (None, None);
        };
        let common = current
            .checked_sub(self.indexed_modules)
            .and_then(|work| work.checked_sub(patterns.current))
            .and_then(|work| work.checked_add(modules));
        let total = |charge: Option<usize>| common?.checked_add(charge?);
        (total(patterns.early), total(patterns.late))
    }
}

async fn verify_image<H>(
    host: &H,
    budget: &mut Budget,
    image: &mut Image,
    bytes: &[u8],
    options: CompileOptions,
    legacy: &mut HistoricalWork,
) -> Result<Target, Fault<H::VerificationError>>
where
    H: CodeVerifier,
{
    // Exclude work paid for other programs while counting the preflight charge.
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
    // Text and JSON modules have exactly one binding and its export.
    // Keep their verification allocation-free, even with a tight budget.
    let module_rows = match image.sections.module_entries {
        0 => 0,
        1 | 2 => {
            let mut inline = [VerificationSlot::default(); 2];
            legacy
                .link(host, budget, image, bytes, &mut inline)
                .map_err(Fault::widen)?;
            0
        }
        rows => rows,
    };
    let instructions = if analysis.depths {
        image.layout.instructions
    } else {
        0
    };
    if module_rows != 0 || instructions != 0 {
        let Ok(count) = usize::try_from(instructions.max(module_rows)) else {
            return Err(Fault::Overflow);
        };
        let Ok(depths) = usize::try_from(instructions) else {
            return Err(Fault::Overflow);
        };
        if depths != 0
            && let Err(stop) = budget.spend(host, Resource::VerifyWork, depths)
        {
            return Err(stop.fault());
        }
        let (mut slots, mut scratch) =
            pin!(jillclimb_verification_storage::reserve(host, budget, count)).await?;
        let view = slots.as_mut();
        if let Err(stop) = scratch.poll(host) {
            return Err(stop.fault());
        }
        let result = (|| {
            if view.len() != count {
                return Err(Fault::Capacity);
            }
            if module_rows != 0 {
                legacy.link(host, &mut scratch, image, bytes, view)?;
            }
            if depths != 0 {
                let flow = view.get_mut(..depths).ok_or(Fault::Capacity)?;
                jillclimb_flow::verify(host, &mut scratch, image, bytes, flow)?;
            }
            Ok(())
        })();
        drop(slots);
        // Latch a stop from the destructor without hiding an earlier bad view.
        if let Err(stop) = scratch.poll(host)
            && !matches!(result, Err(Fault::Capacity))
        {
            return Err(stop.fault());
        }
        if let Err(error) = result {
            return Err(error.widen());
        }
    }
    if let Some(maximum) = analysis.pattern_units {
        pin!(jillclimb_pattern_verify::check(
            host,
            budget,
            image,
            bytes,
            maximum,
            &mut legacy.patterns
        ))
        .await?;
    }
    let Some(work) = budget.used(Resource::VerifyWork).checked_sub(prior) else {
        return Err(Fault::Bytecode(BytecodeError::WorkMismatch));
    };
    image.work = work;
    Ok(Target(analysis.highest_handler_end))
}

/// Compare both address and length before transferring verified bytes.
/// The pointer is used only for identity within this unmoved buffer.
fn confirm_view<H>(
    host: &H,
    budget: &mut Budget,
    checked: *const [u8],
    readable: &[u8],
) -> Result<(), Fault<Infallible>>
where
    H: Cancellation,
{
    budget.poll(host).map_err(Stop::fault)?;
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
) -> Result<(), Fault<Infallible>>
where
    H: Cancellation,
{
    if source.len() != dest.len() {
        return Err(Fault::Capacity);
    }
    for (part, original) in dest.chunks_mut(1024).zip(source.chunks(1024)) {
        budget.poll(host).map_err(Stop::fault)?;
        // The equality check also establishes identical final chunk lengths.
        part.copy_from_slice(original);
    }
    budget.poll(host).map_err(Stop::fault)
}

/// Two earlier tagged installers have the same bootstrap and unsafe
/// loops but different source and potentially different handler sites.
/// Refuse them even in a newer writer's re-save. Only the exact source
/// below is eligible for rewriting. Every earlier installer was shorter.
fn migrate_adapter(header: &Header, payload: &mut [u8]) -> Option<()> {
    // Through the deletion of the private binding in the frozen source.
    const BOOTSTRAP_BYTES: usize = 248;
    let source = payload.get(..header.image.source)?;
    if source == LEGACY_WASM_ADAPTER {
        return migrate_sequence_handlers(header, payload);
    }
    let prefix = LEGACY_WASM_ADAPTER.get(..BOOTSTRAP_BYTES)?;
    if source.starts_with(prefix) {
        let bounded = source.get(..LEGACY_WASM_ADAPTER.len()).unwrap_or(source);
        for line in bounded.split(|&byte| byte == b'\n') {
            if matches!(
                line.trim_ascii(),
                b"for (const item of object(names)) {"
                    | b"for (const value of object(object(descriptor).parameters)) {"
            ) {
                return None;
            }
        }
    }
    Some(())
}

/// Web IDL propagates sequence conversion errors without retrieving
/// the iterator's return method. In the old adapter's two throw handlers
/// load undefined at the lookup, so the existing nullish branch propagates
/// the original exception. This preserves every ordinal and the verifier's
/// reachable instruction count. Accept the migrated form on the next restore.
fn migrate_sequence_handlers(header: &Header, payload: &mut [u8]) -> Option<()> {
    const OPTIONS_LOOKUP: Target = Target(2535);
    const TAG_LOOKUP: Target = Target(9045);
    const CALLEE: Register = Register(5);
    const ITERATOR: Register = Register(1);
    const UNDEFINED: ConstantId = ConstantId(0);
    const LAYOUT: Layout = Layout {
        registers: 2,
        constants: 4890,
        instructions: 9512,
    };
    const SECTIONS: Sections = Sections {
        text_units: 26001,
        functions: 100,
        module_entries: 0,
    };
    let image = &header.image;
    if header.options != CompileOptions::default()
        || image.encoding != SourceEncoding::Utf8
        || image.layout != LAYOUT
        || image.sections != SECTIONS
        || !matches!(
            Constant::decode(payload.get(image.constant(UNDEFINED)?)?)?,
            Constant::Undefined
        )
    {
        return None;
    }

    let absent = Instruction::LoadConstant {
        dst: CALLEE,
        constant: UNDEFINED,
    };
    let lookup = Instruction::GetProperty {
        dst: CALLEE,
        object: ITERATOR,
        key: CALLEE,
    };
    for site in [OPTIONS_LOOKUP, TAG_LOOKUP] {
        let read = |pc| Instruction::decode(payload.get(image.instruction(Target(pc))?)?);
        let Instruction::LoadConstant {
            dst: CALLEE,
            constant,
        } = read(site.0.checked_sub(1)?)?
        else {
            return None;
        };
        let Constant::String(text) = Constant::decode(payload.get(image.constant(constant)?)?)?
        else {
            return None;
        };
        let key = EncodedUnits::from_le_bytes(payload.get(image.text(text)?)?)?;
        let throw = Target(site.0.checked_add(4)?);
        if !key.units().eq("return".encode_utf16())
            || !matches!(read(site.0.checked_sub(2)?)?, Instruction::Handler { dst: CALLEE, target, .. } if target == throw)
            || read(site.0.checked_add(1)?)?
                != (Instruction::Branch {
                    test: CALLEE,
                    target: throw,
                    when: Condition::Nullish,
                })
            || read(throw.0)? != (Instruction::Throw { src: Register(0) })
        {
            return None;
        }
        let op = read(site.0)?;
        if op != absent && op != lookup {
            return None;
        }
        absent.encode(payload.get_mut(image.instruction(site)?)?)?;
    }
    Some(())
}

/// Historical Class bodies contain either an explicit constructor, which
/// enters a body environment, or exactly the synthetic field initializers
/// followed by an undefined return. Restoring the latter's kind changes
/// neither saved instruction sites nor verification cost.
///
/// A private name in a generator can require an extra scope exit on return
/// from a computed key. Old writers omitted that exit. The instruction
/// sites of suspended frames cannot be moved and old records do not say
/// whether the compiler emitted the exit. Refuse the ambiguous combination.
fn migrate_classes(
    host: &impl Cancellation,
    budget: &mut Budget,
    image: &Image,
    bytes: &mut [u8],
) -> Result<(), Fault<Infallible>> {
    let malformed = || Fault::Bytecode(BytecodeError::Encoding);
    let mut end = image.layout.instructions;
    for id in (0..image.sections.functions).rev() {
        budget.poll(host).map_err(Stop::fault)?;
        let slot = image.function(FunctionId(id)).ok_or_else(malformed)?;
        let mut function = bytes
            .get(slot.clone())
            .and_then(Function::decode)
            .ok_or_else(malformed)?;
        let start = function.entry.0;
        // This precedes full verification. Reject overlap before walking any
        // body so the migration stays linear even on invalid input.
        if start >= end {
            return Err(Fault::Bytecode(BytecodeError::Function));
        }
        let region = start..end;
        end = start;
        let mut read = |pc| {
            budget.poll(host).map_err(Stop::fault)?;
            image
                .instruction(Target(pc))
                .and_then(|range| bytes.get(range))
                .and_then(Instruction::decode)
                .ok_or_else(malformed)
        };
        if function.kind.is_generator() {
            let mut private = false;
            for pc in region {
                let op = read(pc)?;
                if matches!(
                    op,
                    Instruction::Declare {
                        kind: Declaration::PrivateName,
                        ..
                    }
                ) {
                    private = true;
                }
                if private
                    && matches!(
                        op,
                        Instruction::Yield { .. } | Instruction::YieldResult { .. }
                    )
                {
                    return Err(Fault::Bytecode(BytecodeError::LegacyClassScope));
                }
            }
        } else if function.kind == FunctionKind::Class
            && function.length == 0
            && function.registers == 1
            && let Some(id) = synthetic_constructor(region, read)?
            && matches!(
                image
                    .constant(id)
                    .and_then(|range| bytes.get(range))
                    .and_then(Constant::decode),
                Some(Constant::Undefined)
            )
        {
            function.kind = FunctionKind::DefaultBase;
            function
                .encode(bytes.get_mut(slot).ok_or_else(malformed)?)
                .ok_or_else(malformed)?;
        }
    }
    Ok(())
}

fn synthetic_constructor(
    mut body: Range<u32>,
    mut read: impl FnMut(u32) -> Result<Instruction, Fault<Infallible>>,
) -> Result<Option<ConstantId>, Fault<Infallible>> {
    let (Some(ret), Some(load)) = (body.next_back(), body.next_back()) else {
        return Ok(None);
    };
    let Instruction::LoadConstant { dst, constant } = read(load)? else {
        return Ok(None);
    };
    if read(ret)? != (Instruction::Return { src: dst }) {
        return Ok(None);
    }
    for (index, pc) in (0..u32::MAX).zip(body) {
        if read(pc)? != (Instruction::RunField { index }) {
            return Ok(None);
        }
    }
    Ok(Some(constant))
}
