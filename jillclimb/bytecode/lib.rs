//! Realm-independent ECMAScript bytecode and its structural verifier.
#![no_std]
#![forbid(unsafe_code)]

use core::future::Future;
use core::ops::Range;

use policy::{Budget, Fault, Host, Limit, Reservation, Resource};

/// Declare both directions of the private subopcode encoding together.
macro_rules! operators {
    ($name:ident { $($variant:ident = $tag:literal),* $(,)? }) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        #[non_exhaustive]
        pub enum $name {
            $($variant),*
        }

        impl Selector for $name {
            fn encode(self) -> u8 {
                match self {
                    $(Self::$variant => $tag),*
                }
            }

            fn decode(tag: u8) -> Option<Self> {
                match tag {
                    $($tag => Some(Self::$variant),)*
                    _ => None,
                }
            }
        }
    };
}

/// A record tag, ordered words and an optional selector after `;`.
/// Generate both directions from one inventory. Unused storage is always zero.
macro_rules! records {
    (@encode u32, $field:ident) => { $field };
    (@encode $ty:ident, $field:ident) => { $field.0 };
    (@decode u32, $word:expr) => { $word };
    (@decode $ty:ident, $word:expr) => { $ty($word) };
    ($(#[$doc:meta])* $kind:ident, $width:ident, $($tag:literal => $name:ident $({
        $($field:ident: $ty:ident),* $(; $extra:ident: $selector:ident)?
    })?,)+) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        #[non_exhaustive]
        $(#[$doc])*
        pub enum $kind {
            $( $name $( { $( $field: $ty, )* $( $extra: $selector, )? } )?, )+
        }

        impl $kind {
            fn encode(self, slot: &mut [u8]) -> Option<()> {
                let slot = slot.first_chunk_mut::<$width>()?;
                let ([opcode, selector], payload) = slot.split_first_chunk_mut::<2>()?;
                let mut words = payload.as_chunks_mut::<4>().0.iter_mut();
                *selector = 0;
                match self {
                    $( Self::$name $( { $($field,)* $($extra,)? } )? => {
                        *opcode = $tag;
                        $(
                            $( *words.next()? = records!(@encode $ty, $field).to_le_bytes(); )*
                            $( *selector = $extra.encode(); )?
                        )?
                    }, )+
                }
                for unused in words {
                    *unused = [0; 4];
                }
                Some(())
            }

            fn decode(slot: &[u8]) -> Option<Self> {
                let slot = slot.first_chunk::<$width>()?;
                let (&[opcode, mut selector], payload) = slot.split_first_chunk::<2>()?;
                let mut words = payload.as_chunks::<4>().0.iter().copied().map(u32::from_le_bytes);
                let instruction = match opcode {
                    $( $tag => Self::$name $( {
                        $( $field: records!(@decode $ty, words.next()?), )*
                        $( $extra: $selector::decode(core::mem::take(&mut selector))?, )?
                    } )?, )+
                    _ => return None,
                };
                if selector != 0 || words.any(|unused| unused != 0) {
                    return None;
                }
                Some(instruction)
            }
        }
    };
}

/// Compatibility version of the typed instruction set and cache metadata.
/// Bump for incompatible changes, including changes in opcode semantics.
pub const BYTECODE_VERSION: u32 = 1;

const INSTRUCTION_BYTES: usize = 14;
const FUNCTION_BYTES: usize = 26;
const MODULE_ENTRY_BYTES: usize = 10;
const CONSTANT_BYTES: usize = 9;

/// The two slice views must refer to the same exclusively owned, stable bytes.
/// Dropping the buffer or a pending allocation must release its reservation.
pub trait CodeHost: Host {
    type BytecodeBuffer: AsRef<[u8]> + AsMut<[u8]>;

    fn bytecode_buffer(
        &self,
        bytes: usize,
    ) -> impl Future<Output = Result<Self::BytecodeBuffer, Self::Error>>;
}

/// An immutable, structurally verified program. Only the verifier can create one.
pub struct Program<B> {
    buffer: B,
    image: Image,
    options: CompileOptions,
}

impl<B: AsRef<[u8]>> Program<B> {
    /// Recheck per-program limits in the executing realm. Cached code carries
    /// neither a policy nor a balance of spendable resources.
    pub fn admit<H>(&self, host: &H, budget: &mut Budget) -> Result<(), Fault<H::Error>>
    where
        H: Host,
    {
        budget.check(host)?;
        for (resource, size) in [
            (Resource::SourceBytes, self.source_len()),
            (Resource::BytecodeBytes, self.byte_len()),
            (Resource::VerifyWork, self.verify_work()),
        ] {
            if let Limit::Finite(limit) = budget.policy().limit(resource)
                && size > limit
            {
                return Err(Fault::Exhausted(resource));
            }
        }
        Ok(())
    }

    /// Uniform view for frames executing borrowed or realm-retained code.
    pub fn borrowed(&self) -> Option<Program<&[u8]>> {
        Some(Program {
            buffer: self.buffer.as_ref().get(..self.byte_len())?,
            image: self.image,
            options: self.options,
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
        H: CodeHost,
    {
        self.admit(host, budget)?;
        let bytes = self.byte_len();
        budget.charge(host, Resource::Fuel, bytes)?;
        let (mut buffer, mut guard) = budget
            .storage(host, bytes, || host.bytecode_buffer(bytes))
            .await?;
        let original = self.buffer.as_ref().get(..bytes).ok_or(Fault::Capacity)?;
        copy_bytes(host, &mut guard, buffer.as_mut(), original)?;
        let program = Program {
            buffer,
            image: self.image,
            options: self.options,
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

    pub fn source_bytes(&self) -> Option<&[u8]> {
        self.buffer.as_ref().get(..self.source_len())
    }

    pub fn source(&self) -> Option<&str> {
        str::from_utf8(self.source_bytes()?).ok()
    }

    /// Decoded UTF-16, preserving unpaired surrogates. Charge guest work
    /// for iteration and materialization in the running realm.
    pub fn text(&self, text: Text) -> Option<impl ExactSizeIterator<Item = u16> + Clone + '_> {
        let bytes = self.buffer.as_ref().get(self.image.text(text)?)?;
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
        let bytes = self.buffer.as_ref().get(self.image.limbs(limbs)?)?;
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
        Constant::decode(self.buffer.as_ref().get(slot)?)
    }

    pub fn module_entry(&self, id: ModuleEntryId) -> Option<ModuleEntry> {
        let slot = self.image.module_entry(id)?;
        ModuleEntry::decode(self.buffer.as_ref().get(slot)?)
    }

    pub fn function(&self, id: FunctionId) -> Option<Function> {
        let slot = self.image.function(id)?;
        Function::decode(self.buffer.as_ref().get(slot)?)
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
        Instruction::decode(self.buffer.as_ref().get(slot)?)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CompileOptions {
    pub goal: Goal,
    pub strict: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Goal {
    #[default]
    Script,
    Module,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Layout {
    pub registers: u32,
    pub constants: u32,
    pub instructions: u32,
}

impl Layout {
    pub fn byte_len(self, source_bytes: usize, sections: Sections) -> Option<usize> {
        Some(Image::new(source_bytes, self, sections)?.bytes)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Sections {
    pub text_units: u32,
    pub functions: u32,
    pub module_entries: u32,
}

records! {
    /// The order of requests is observable. Each request is followed by its
    /// attributes, then the imports or indirect exports from that request.
    /// Local bindings and exports stand alone. No row contains host identity.
    ModuleEntry, MODULE_ENTRY_BYTES,
    0 => Request { specifier: ConstantId },
    1 => Attribute { key: ConstantId, value: ConstantId },
    2 => Import { local: ConstantId, imported: ConstantId },
    3 => ImportNamespace { local: ConstantId },
    4 => ExportFrom { imported: ConstantId, exported: ConstantId },
    5 => ExportNamespace { exported: ConstantId },
    6 => ExportStar,
    7 => Export { local: ConstantId, exported: ConstantId },
    8 => Binding { name: ConstantId; kind: Declaration },
    9 => Function { name: ConstantId, function: FunctionId },
}

impl ModuleEntry {
    const fn is_var(self) -> bool {
        matches!(
            self,
            Self::Binding {
                kind: Declaration::Var,
                ..
            }
        )
    }

    const fn key(self) -> Option<(Domain, ConstantId)> {
        match self {
            Self::Request { .. } | Self::ExportStar => None,
            Self::Attribute { key, .. } => Some((Domain::Attribute, key)),
            Self::Import { local, .. } | Self::ImportNamespace { local } => {
                Some((Domain::Local, local))
            }
            Self::Binding { name, .. } | Self::Function { name, .. } => Some((Domain::Local, name)),
            Self::ExportFrom { exported, .. }
            | Self::ExportNamespace { exported }
            | Self::Export { exported, .. } => Some((Domain::Export, exported)),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ModuleEntryId(pub u32);

records! {
    Instruction, INSTRUCTION_BYTES,
    0 => LoadConstant { dst: Register, constant: ConstantId },
    1 => Unary { dst: Register, src: Register; op: UnaryOp },
    2 => Binary { dst: Register, left: Register, right: Register; op: BinaryOp },
    3 => Return { src: Register },
    4 => Move { dst: Register, src: Register },
    5 => Jump { target: Target },
    6 => Branch { test: Register, target: Target; when: Condition },
    7 => Throw { src: Register },
    8 => Declare { name: ConstantId; kind: Declaration },
    9 => Initialize { name: ConstantId, src: Register },
    10 => LoadName { dst: Register, name: ConstantId },
    11 => StoreName { name: ConstantId, src: Register; strict: bool },
    12 => TypeofName { dst: Register, name: ConstantId },
    13 => EnterScope,
    14 => LeaveScope,
    15 => CloneScope,
    16 => NewObject { dst: Register },
    17 => NewArray { dst: Register },
    18 => DefineProperty { object: Register, key: Register, value: Register },
    19 => GetProperty { dst: Register, object: Register, key: Register },
    20 => SetProperty { object: Register, key: Register, value: Register; strict: bool },
    // The call window holds the callee, receiver (Call only), then count arguments.
    21 => Call { dst: Register, callee: Register, count: u32 },
    22 => Construct { dst: Register, callee: Register, count: u32 },
    // Region ends immediately before target. Only guest throws enter a handler.
    23 => Handler { target: Target, dst: Register, scopes: u32 },
    24 => Closure { dst: Register, function: FunctionId },
    25 => Argument { dst: Register, index: u32 },
    26 => Rest { dst: Register, start: u32 },
    27 => This { dst: Register },
    28 => NewTarget { dst: Register },
    29 => ToPropertyKey { dst: Register, src: Register },
    30 => SetPrototype { object: Register, value: Register },
    31 => RegExp { dst: Register, pattern: ConstantId, flags: ConstantId },
    32 => IteratorKey { dst: Register },
    33 => RequireObject { src: Register },
    34 => DeleteProperty { dst: Register, object: Register, key: Register; strict: bool },
    35 => DeleteName { dst: Register, name: ConstantId },
    36 => ToString { dst: Register, src: Register },
    37 => ForInStart { dst: Register, object: Register },
    38 => ForInNext { dst: Register, enumerator: Register },
    39 => DefineMethod { object: Register, key: Register, function: FunctionId; kind: MethodKind },
    40 => Arguments { dst: Register; mapped: bool },
    // Source followed by count excluded property keys. The result is a preallocated object.
    41 => CopyDataProperties { dst: Register, src: Register, count: u32 },
}

trait Selector: Sized {
    fn encode(self) -> u8;
    fn decode(tag: u8) -> Option<Self>;
}

impl Selector for bool {
    fn encode(self) -> u8 {
        u8::from(self)
    }

    fn decode(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
}

operators!(Declaration {
    Var = 0, Let = 1, Const = 2, FunctionName = 3, BodyVarCopy = 4, BodyVarShared = 5,
});
operators!(UnaryOp {
    Plus = 0, Minus = 1, Not = 2, BitNot = 3, Void = 4, Typeof = 5,
    ToNumeric = 6, Increment = 7, Decrement = 8,
});
operators!(BinaryOp {
    Add = 0, Subtract = 1, Multiply = 2, Divide = 3, Remainder = 4,
    StrictEqual = 5, StrictNotEqual = 6, Equal = 7, NotEqual = 8,
    Less = 9, LessEqual = 10, Greater = 11, GreaterEqual = 12,
    BitAnd = 13, BitOr = 14, BitXor = 15, LeftShift = 16, RightShift = 17,
    UnsignedRightShift = 18, Exponentiate = 19, In = 20, InstanceOf = 21,
});
operators!(Condition { Truthy = 0, Falsy = 1, Nullish = 2, NotNullish = 3 });

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Register(pub u32);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ConstantId(pub u32);

/// An instruction ordinal, so a jump cannot enter an operand or data.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Target(pub u32);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FunctionId(pub u32);

/// Static metadata. Captured environments and function objects belong to the realm.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Function {
    pub kind: FunctionKind,
    pub strict: bool,
    pub entry: Target,
    pub registers: u32,
    pub length: u32,
    pub name: Option<ConstantId>,
    pub source_start: u32,
    pub source_end: u32,
}

impl Function {
    fn encode(self, slot: &mut [u8]) -> Option<()> {
        let slot = slot.first_chunk_mut::<FUNCTION_BYTES>()?;
        let (header, payload) = slot.split_first_chunk_mut::<2>()?;
        let flags = u8::from(self.strict) | (u8::from(self.name.is_some()) << 1);
        *header = [self.kind.encode(), flags];
        let words = [
            self.entry.0,
            self.registers,
            self.length,
            self.name.map_or(0, |id| id.0),
            self.source_start,
            self.source_end,
        ];
        for (out, word) in payload.as_chunks_mut::<4>().0.iter_mut().zip(words) {
            *out = word.to_le_bytes();
        }
        Some(())
    }

    fn decode(slot: &[u8]) -> Option<Self> {
        let (&[kind, flags], payload) = slot.split_first_chunk::<2>()?;
        let ([entry, registers, length, name, start, end], []) = payload.as_chunks::<4>() else {
            return None;
        };
        let name = match (flags, u32::from_le_bytes(*name)) {
            (0 | 1, 0) => None,
            (2 | 3, index) => Some(ConstantId(index)),
            _ => return None,
        };
        Some(Self {
            kind: FunctionKind::decode(kind)?,
            strict: flags & 1 != 0,
            entry: Target(u32::from_le_bytes(*entry)),
            registers: u32::from_le_bytes(*registers),
            length: u32::from_le_bytes(*length),
            name,
            source_start: u32::from_le_bytes(*start),
            source_end: u32::from_le_bytes(*end),
        })
    }

    fn valid_span(self, source: &[u8]) -> bool {
        // Source was copied from a str. Only the two endpoints can split
        // a UTF-8 sequence; scanning overlapping bodies would be quadratic.
        let boundary = |pos: u32| {
            let Ok(offset) = usize::try_from(pos) else {
                return false;
            };
            offset == source.len()
                || source
                    .get(offset)
                    .is_some_and(|byte| !matches!(byte, 0x80..=0xbf))
        };
        self.source_start <= self.source_end
            && boundary(self.source_start)
            && boundary(self.source_end)
    }
}

operators!(FunctionKind {
    Normal = 0, Method = 1, Arrow = 2, Async = 3, AsyncMethod = 4,
    AsyncArrow = 5, Generator = 6, GeneratorMethod = 7, AsyncGenerator = 8,
    AsyncGeneratorMethod = 9, Class = 10,
});

operators!(MethodKind {
    ObjectMethod = 0, ObjectGetter = 1, ObjectSetter = 2,
    ClassMethod = 3, ClassGetter = 4, ClassSetter = 5,
});

impl MethodKind {
    fn accepts(self, function: Function) -> bool {
        if matches!(
            self,
            Self::ClassMethod | Self::ClassGetter | Self::ClassSetter
        ) && !function.strict
        {
            return false;
        }
        match self {
            Self::ObjectMethod | Self::ClassMethod => matches!(
                function.kind,
                FunctionKind::Method
                    | FunctionKind::GeneratorMethod
                    | FunctionKind::AsyncMethod
                    | FunctionKind::AsyncGeneratorMethod
            ),
            Self::ObjectGetter | Self::ClassGetter => {
                function.kind == FunctionKind::Method && function.length == 0
            }
            Self::ObjectSetter | Self::ClassSetter => {
                function.kind == FunctionKind::Method && function.length <= 1
            }
        }
    }
}

/// Range in the pool of decoded UTF-16 code units.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Text {
    pub start: u32,
    pub len: u32,
}

/// `BigInt` magnitude in the literal pool. The offset counts 16-bit units.
/// The length counts 32-bit limbs. Zero has no limbs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Limbs {
    pub start: u32,
    pub len: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum Constant {
    Undefined,
    Null,
    Boolean(bool),
    Number(f64),
    String(Text),
    BigInt(Limbs),
}

impl Constant {
    fn encode(self, slot: &mut [u8]) -> Option<()> {
        let (tag, rest) = slot.split_first_mut()?;
        let value = rest.first_chunk_mut::<8>()?;
        let (kind, bits) = match self {
            Self::Undefined => (0, 0),
            Self::Null => (1, 0),
            Self::Boolean(b) => (2, u64::from(b)),
            Self::Number(n) => (3, n.to_bits()),
            Self::BigInt(limbs) => (5, u64::from(limbs.start) | (u64::from(limbs.len) << 32)),
            Self::String(text) => (4, u64::from(text.start) | (u64::from(text.len) << 32)),
        };
        *tag = kind;
        *value = bits.to_le_bytes();
        Some(())
    }

    fn decode(slot: &[u8]) -> Option<Self> {
        let (&tag, rest) = slot.split_first()?;
        let bits = u64::from_le_bytes(*rest.first_chunk()?);
        match (tag, bits) {
            (0, 0) => Some(Self::Undefined),
            (1, 0) => Some(Self::Null),
            (2, 0 | 1) => Some(Self::Boolean(bits != 0)),
            (3, _) => Some(Self::Number(f64::from_bits(bits))),
            (5, _) => Some(Self::BigInt(Limbs {
                start: u32::from_le_bytes(*rest.first_chunk()?),
                len: u32::from_le_bytes(*rest.last_chunk()?),
            })),
            (4, _) => Some(Self::String(Text {
                start: u32::from_le_bytes(*rest.first_chunk()?),
                len: u32::from_le_bytes(*rest.last_chunk()?),
            })),
            _ => None,
        }
    }
}

/// A fixed-size emission pass. It never exposes partially written code.
pub struct Builder<B> {
    image: Image,
    buffer: B,
    options: CompileOptions,
    functions: u32,
    module_entries: u32,
    units: u32,
    constants: u32,
    instructions: u32,
}

impl<B: AsRef<[u8]> + AsMut<[u8]>> Builder<B> {
    /// Lowering's last allocation, after its sizing pass. The source limit was
    /// charged by the parser. Importers must charge it themselves.
    pub async fn new<'a, H>(
        host: &H,
        budget: &'a mut Budget,
        source: &str,
        options: CompileOptions,
        layout: Layout,
    ) -> Result<(Self, Reservation<'a>), Fault<H::Error>>
    where
        H: CodeHost<BytecodeBuffer = B>,
    {
        Self::with_sections(host, budget, source, options, layout, Sections::default()).await
    }

    pub async fn with_text<'a, H>(
        host: &H,
        budget: &'a mut Budget,
        source: &str,
        options: CompileOptions,
        layout: Layout,
        units: u32,
    ) -> Result<(Self, Reservation<'a>), Fault<H::Error>>
    where
        H: CodeHost<BytecodeBuffer = B>,
    {
        let sections = Sections {
            text_units: units,
            ..Sections::default()
        };
        Self::with_sections(host, budget, source, options, layout, sections).await
    }

    pub async fn with_sections<'a, H>(
        host: &H,
        budget: &'a mut Budget,
        source: &str,
        options: CompileOptions,
        layout: Layout,
        sections: Sections,
    ) -> Result<(Self, Reservation<'a>), Fault<H::Error>>
    where
        H: CodeHost<BytecodeBuffer = B>,
    {
        budget.check(host)?;
        if layout.registers == 0 || sections.functions >= layout.instructions {
            return Err(Fault::InvalidState);
        }
        if sections.module_entries != 0 && options.goal != Goal::Module {
            return Err(Fault::InvalidState);
        }
        let image = Image::new(source.len(), layout, sections).ok_or(Fault::Overflow)?;
        budget.charge(host, Resource::BytecodeBytes, image.bytes)?;
        budget.charge(host, Resource::VerifyWork, image.work)?;
        let (mut buffer, mut budget) = budget
            .storage(host, image.bytes, || host.bytecode_buffer(image.bytes))
            .await?;
        let dest = buffer
            .as_mut()
            .get_mut(..image.source)
            .ok_or(Fault::Capacity)?;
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
        };
        Ok((builder, budget))
    }

    pub fn unit(&mut self, unit: u16) -> Option<()> {
        let slot = self.image.text(Text {
            start: self.units,
            len: 1,
        })?;
        let out = self.buffer.as_mut().get_mut(slot)?;
        *out.first_chunk_mut()? = unit.to_le_bytes();
        self.units = self.units.checked_add(1)?;
        Some(())
    }

    /// Emit a magnitude directly into its planned reservation. Initialize the
    /// whole span so padding exported in the pool never exposes stale bytes.
    pub fn limbs<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        capacity: u32,
        write: impl FnOnce(&mut [u8], &mut Budget) -> Result<usize, Fault<H::Error>>,
    ) -> Result<Limbs, Fault<H::Error>>
    where
        H: Host,
    {
        let start = self.units;
        let units = capacity.checked_mul(2).ok_or(Fault::Overflow)?;
        let end = start.checked_add(units).ok_or(Fault::Overflow)?;
        let slot = self
            .image
            .text(Text { start, len: units })
            .ok_or(Fault::InvalidState)?;
        budget.charge(
            host,
            Resource::CompileWork,
            usize::try_from(capacity).map_err(|_| Fault::Overflow)?,
        )?;
        let bytes = self.buffer.as_mut().get_mut(slot).ok_or(Fault::Capacity)?;
        for chunk in bytes.chunks_mut(1024) {
            budget.check(host)?;
            chunk.fill(0);
        }
        let len = u32::try_from(write(bytes, budget)?).map_err(|_| Fault::Overflow)?;
        budget.check(host)?;
        if len > capacity {
            return Err(Fault::InvalidState);
        }
        self.units = end;
        Ok(Limbs { start, len })
    }

    pub fn constant(&mut self, value: Constant) -> Option<ConstantId> {
        let id = ConstantId(self.constants);
        let slot = self.image.constant(id)?;
        value.encode(self.buffer.as_mut().get_mut(slot)?)?;
        self.constants = self.constants.checked_add(1)?;
        Some(id)
    }

    pub fn module_entry(&mut self, value: ModuleEntry) -> Option<ModuleEntryId> {
        let id = ModuleEntryId(self.module_entries);
        let slot = self.image.module_entry(id)?;
        value.encode(self.buffer.as_mut().get_mut(slot)?)?;
        self.module_entries = self.module_entries.checked_add(1)?;
        Some(id)
    }

    pub fn function(&mut self, value: Function) -> Option<FunctionId> {
        let id = FunctionId(self.functions);
        let slot = self.image.function(id)?;
        value.encode(self.buffer.as_mut().get_mut(slot)?)?;
        self.functions = self.functions.checked_add(1)?;
        Some(id)
    }

    pub const fn current(&self) -> Target {
        Target(self.instructions)
    }

    pub fn emit(&mut self, instruction: Instruction) -> Option<Target> {
        let target = self.current();
        let slot = self.image.instruction(target)?;
        instruction.encode(self.buffer.as_mut().get_mut(slot)?)?;
        self.instructions = self.instructions.checked_add(1)?;
        Some(target)
    }

    /// Resolve a forward branch. The final verifier checks even unpatched targets.
    pub fn patch(&mut self, from: Target, to: Target) -> Option<()> {
        if from.0 >= self.instructions {
            return None;
        }
        let slot = self.image.instruction(from)?;
        let bytes = self.buffer.as_mut().get_mut(slot)?;
        let mut instruction = Instruction::decode(bytes)?;
        let (Instruction::Jump { target }
        | Instruction::Branch { target, .. }
        | Instruction::Handler { target, .. }) = &mut instruction
        else {
            return None;
        };
        *target = to;
        instruction.encode(bytes)
    }

    /// Verify the entire final image, including unreachable instructions.
    pub fn finish<H>(self, host: &H, budget: &mut Budget) -> Result<Program<B>, Fault<H::Error>>
    where
        H: Host,
    {
        budget.check(host)?;
        let layout = self.image.layout;
        if self.units != self.image.sections.text_units
            || self.functions != self.image.sections.functions
            || self.module_entries != self.image.sections.module_entries
            || self.constants != layout.constants
            || self.instructions != layout.instructions
        {
            return Err(Fault::InvalidState);
        }
        let mut image = self.image;
        image.verify(host, budget, self.buffer.as_ref(), self.options)?;
        Ok(Program {
            image,
            buffer: self.buffer,
            options: self.options,
        })
    }
}

/// Checked section boundaries. The VM never reads pointers from the image.
#[derive(Clone, Copy)]
struct Image {
    layout: Layout,
    sections: Sections,
    source: usize,
    constants: usize,
    functions: usize,
    module_entries: usize,
    code: usize,
    bytes: usize,
    work: usize,
}

impl Image {
    fn new(source: usize, layout: Layout, sections: Sections) -> Option<Self> {
        let constants = usize::try_from(layout.constants).ok()?;
        let instructions = usize::try_from(layout.instructions).ok()?;
        let registers = usize::try_from(layout.registers).ok()?;
        let functions = usize::try_from(sections.functions).ok()?;
        let text_len = usize::try_from(sections.text_units).ok()?;
        let pool_end = source.checked_add(text_len.checked_mul(2)?)?;
        let constants_end = pool_end.checked_add(constants.checked_mul(CONSTANT_BYTES)?)?;
        let entries = usize::try_from(sections.module_entries).ok()?;
        let module_entries = constants_end.checked_add(functions.checked_mul(FUNCTION_BYTES)?)?;
        let code = module_entries.checked_add(entries.checked_mul(MODULE_ENTRY_BYTES)?)?;
        let bytes = code.checked_add(instructions.checked_mul(INSTRUCTION_BYTES)?)?;
        let work = registers
            .checked_add(functions)?
            .checked_add(entries)?
            .checked_add(text_len)?
            .checked_add(constants)?
            .checked_add(instructions)?;
        Some(Self {
            layout,
            source,
            sections,
            constants: pool_end,
            functions: constants_end,
            module_entries,
            code,
            bytes,
            work,
        })
    }

    fn verify<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        bytes: &[u8],
        options: CompileOptions,
    ) -> Result<(), Fault<H::Error>>
    where
        H: Host,
    {
        let constants = bytes
            .get(self.constants..self.functions)
            .ok_or(Fault::Capacity)?;
        let (constants, []) = constants.as_chunks::<CONSTANT_BYTES>() else {
            return Err(Fault::InvalidState);
        };
        for slot in constants {
            budget.check(host)?;
            match Constant::decode(slot).ok_or(Fault::InvalidState)? {
                Constant::String(text) => {
                    self.text(text).ok_or(Fault::InvalidState)?;
                }
                Constant::BigInt(limbs) => {
                    let range = self.limbs(limbs).ok_or(Fault::InvalidState)?;
                    let data = bytes.get(range).ok_or(Fault::Capacity)?;
                    if limbs.len != 0 && data.last_chunk::<4>().is_none_or(|word| *word == [0; 4]) {
                        return Err(Fault::InvalidState);
                    }
                }
                Constant::Undefined
                | Constant::Null
                | Constant::Boolean(_)
                | Constant::Number(_) => {}
            }
        }
        let code = bytes.get(self.code..self.bytes).ok_or(Fault::Capacity)?;
        let (code, []) = code.as_chunks::<INSTRUCTION_BYTES>() else {
            return Err(Fault::InvalidState);
        };

        let functions = bytes
            .get(self.functions..self.module_entries)
            .ok_or(Fault::Capacity)?;
        let (functions, []) = functions.as_chunks::<FUNCTION_BYTES>() else {
            return Err(Fault::InvalidState);
        };
        let source = bytes.get(..self.source).ok_or(Fault::Capacity)?;
        let mut verifier = Verifier {
            layout: self.layout,
            constants,
            code,
            functions: self.sections.functions,
            region: 0..0,
            strict: options.strict || options.goal == Goal::Module,
            prologue: Prologue::Entry,
            arguments: None,
            var_prefix: 0,
            headers: functions,
        };
        let mut registers = self.layout.registers;
        for slot in functions {
            budget.check(host)?;
            let function = Function::decode(slot).ok_or(Fault::InvalidState)?;
            if !function.valid_span(source)
                || (function.kind == FunctionKind::Class && !function.strict)
                || function.registers == 0
                || function.name.is_some_and(|id| !verifier.name(id))
                || ((options.strict || options.goal == Goal::Module) && !function.strict)
            {
                return Err(Fault::InvalidState);
            }
            let work = usize::try_from(function.registers).map_err(|_| Fault::Overflow)?;
            budget.charge(host, Resource::VerifyWork, work)?;
            self.work = self.work.checked_add(work).ok_or(Fault::Overflow)?;
            verifier.region(host, budget, function.entry.0, registers)?;
            verifier.arguments = if matches!(
                function.kind,
                FunctionKind::Arrow | FunctionKind::AsyncArrow
            ) {
                None
            } else {
                Some(function.length)
            };
            verifier.strict = function.strict;
            registers = function.registers;
        }
        verifier.region(host, budget, self.layout.instructions, registers)?;
        if self.sections.module_entries != 0 {
            ModuleVerifier {
                image: self,
                bytes,
                host,
                budget,
            }
            .verify()?;
        }
        budget.check(host)
    }

    fn text(&self, text: Text) -> Option<Range<usize>> {
        let end = text.start.checked_add(text.len)?;
        if end > self.sections.text_units {
            return None;
        }
        let offset = |pos| {
            self.source
                .checked_add(usize::try_from(pos).ok()?.checked_mul(2)?)
        };
        Some(offset(text.start)?..offset(end)?)
    }

    fn limbs(&self, limbs: Limbs) -> Option<Range<usize>> {
        self.text(Text {
            start: limbs.start,
            len: limbs.len.checked_mul(2)?,
        })
    }

    fn constant(&self, id: ConstantId) -> Option<Range<usize>> {
        if id.0 >= self.layout.constants {
            return None;
        }
        let offset = usize::try_from(id.0).ok()?.checked_mul(CONSTANT_BYTES)?;
        let start = self.constants.checked_add(offset)?;
        Some(start..start.checked_add(CONSTANT_BYTES)?)
    }

    fn module_entry(&self, id: ModuleEntryId) -> Option<Range<usize>> {
        if id.0 >= self.sections.module_entries {
            return None;
        }
        let offset = usize::try_from(id.0)
            .ok()?
            .checked_mul(MODULE_ENTRY_BYTES)?;
        let start = self.module_entries.checked_add(offset)?;
        Some(start..start.checked_add(MODULE_ENTRY_BYTES)?)
    }

    fn function(&self, id: FunctionId) -> Option<Range<usize>> {
        if id.0 >= self.sections.functions {
            return None;
        }
        let offset = usize::try_from(id.0).ok()?.checked_mul(FUNCTION_BYTES)?;
        let start = self.functions.checked_add(offset)?;
        Some(start..start.checked_add(FUNCTION_BYTES)?)
    }

    fn instruction(&self, target: Target) -> Option<Range<usize>> {
        if target.0 >= self.layout.instructions {
            return None;
        }
        let offset = usize::try_from(target.0)
            .ok()?
            .checked_mul(INSTRUCTION_BYTES)?;
        let start = self.code.checked_add(offset)?;
        Some(start..start.checked_add(INSTRUCTION_BYTES)?)
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Prologue {
    Entry,
    Scope,
    Done,
}

struct Verifier<'a> {
    layout: Layout,
    constants: &'a [[u8; CONSTANT_BYTES]],
    code: &'a [[u8; INSTRUCTION_BYTES]],
    functions: u32,
    region: Range<u32>,
    strict: bool,
    prologue: Prologue,
    arguments: Option<u32>,
    var_prefix: u32,
    headers: &'a [[u8; FUNCTION_BYTES]],
}

impl Verifier<'_> {
    /// Strictly increasing entries partition all instructions, including
    /// unreachable code. Each partition has an independent register file.
    fn region<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        end: u32,
        registers: u32,
    ) -> Result<(), Fault<H::Error>>
    where
        H: Host,
    {
        let start = self.region.end;
        if start >= end || end > self.layout.instructions {
            return Err(Fault::InvalidState);
        }
        self.region = start..end;
        self.layout.registers = registers;
        self.var_prefix = 0;
        self.prologue = Prologue::Entry;
        for index in start..end {
            budget.check(host)?;
            let slot = self
                .code
                .get(usize::try_from(index).map_err(|_| Fault::Overflow)?)
                .ok_or(Fault::InvalidState)?;
            let instruction = Instruction::decode(slot).ok_or(Fault::InvalidState)?;
            if !self.valid(instruction, index, index.checked_add(1) == Some(end)) {
                return Err(Fault::InvalidState);
            }
        }
        Ok(())
    }

    fn valid(&mut self, instruction: Instruction, index: u32, last: bool) -> bool {
        if last
            && !matches!(
                instruction,
                Instruction::Return { .. } | Instruction::Throw { .. } | Instruction::Jump { .. }
            )
        {
            return false;
        }
        if let Instruction::Declare { kind, .. } = instruction {
            // Mapped arguments address a prefix of Var declarations in reverse
            // formal order. Check the prefix once, independent of claimed arity.
            if kind == Declaration::Var
                && index.checked_sub(self.region.start) == Some(self.var_prefix)
            {
                let Some(next) = self.var_prefix.checked_add(1) else {
                    return false;
                };
                self.var_prefix = next;
            }
            if self.prologue == Prologue::Done
                || (matches!(kind, Declaration::BodyVarCopy | Declaration::BodyVarShared)
                    && (self.region.start == 0 || self.prologue != Prologue::Scope))
            {
                return false;
            }
        } else if matches!(instruction, Instruction::EnterScope) {
            self.prologue = Prologue::Scope;
        } else {
            self.prologue = Prologue::Done;
        }
        let register = |id: Register| id.0 < self.layout.registers;
        match instruction {
            Instruction::LoadConstant { dst, constant } => {
                register(dst) && constant.0 < self.layout.constants
            }
            Instruction::Unary { dst, src, .. }
            | Instruction::ForInStart { dst, object: src }
            | Instruction::ForInNext {
                dst,
                enumerator: src,
            }
            | Instruction::ToString { dst, src }
            | Instruction::Move { dst, src }
            | Instruction::ToPropertyKey { dst, src } => register(dst) && register(src),
            Instruction::Binary {
                dst, left, right, ..
            } => register(dst) && register(left) && register(right),
            Instruction::RequireObject { src }
            | Instruction::Return { src }
            | Instruction::Throw { src } => register(src),
            Instruction::NewObject { dst }
            | Instruction::NewArray { dst }
            | Instruction::IteratorKey { dst }
            | Instruction::This { dst } => register(dst),
            Instruction::Closure { dst, function } => register(dst) && function.0 < self.functions,
            Instruction::DefineMethod {
                object,
                key,
                function,
                kind,
            } => {
                let Ok(id) = usize::try_from(function.0) else {
                    return false;
                };
                register(object)
                    && register(key)
                    && self
                        .headers
                        .get(id)
                        .and_then(|slot| Function::decode(slot))
                        .is_some_and(|body| kind.accepts(body))
            }
            Instruction::RegExp {
                dst,
                pattern,
                flags,
            } => register(dst) && self.name(pattern) && self.name(flags),
            Instruction::SetPrototype { object, value } => register(object) && register(value),
            Instruction::Arguments { dst, mapped } => {
                let Some(length) = self.arguments.take() else {
                    return false;
                };
                register(dst) && (!mapped || (!self.strict && self.var_prefix >= length))
            }
            Instruction::CopyDataProperties { dst, src, count } => {
                register(dst)
                    && src
                        .0
                        .checked_add(count)
                        .is_some_and(|last| register(Register(last)))
            }
            Instruction::Argument { dst, .. }
            | Instruction::Rest { dst, .. }
            | Instruction::NewTarget { dst } => self.region.start != 0 && register(dst),
            Instruction::DeleteName { dst, name } => {
                !self.strict && register(dst) && self.name(name)
            }
            Instruction::GetProperty { dst, object, key }
            | Instruction::DeleteProperty {
                dst, object, key, ..
            } => register(dst) && register(object) && register(key),
            Instruction::SetProperty {
                object, key, value, ..
            }
            | Instruction::DefineProperty { object, key, value } => {
                register(object) && register(key) && register(value)
            }
            Instruction::Call { dst, callee, count }
            | Instruction::Construct { dst, callee, count } => {
                let receiver = u32::from(matches!(instruction, Instruction::Call { .. }));
                let last = callee
                    .0
                    .checked_add(receiver)
                    .and_then(|offset| offset.checked_add(count));
                register(dst) && last.is_some_and(|offset| register(Register(offset)))
            }
            Instruction::Handler {
                target,
                dst,
                scopes,
            } => {
                register(dst)
                    && self.branch(target)
                    && index < target.0
                    && index
                        .checked_sub(self.region.start)
                        .is_some_and(|depth| scopes <= depth)
            }
            Instruction::Jump { target } => self.branch(target),
            Instruction::Branch { test, target, .. } => register(test) && self.branch(target),
            Instruction::Declare { name, .. } => self.name(name),
            Instruction::Initialize { name, src } | Instruction::StoreName { name, src, .. } => {
                self.name(name) && register(src)
            }
            Instruction::LoadName { dst, name } | Instruction::TypeofName { dst, name } => {
                self.name(name) && register(dst)
            }
            // The VM must also enforce the current frame's dynamic scope boundary.
            Instruction::EnterScope | Instruction::LeaveScope | Instruction::CloneScope => true,
        }
    }

    fn name(&self, name: ConstantId) -> bool {
        let Ok(i) = usize::try_from(name.0) else {
            return false;
        };
        let Some(slot) = self.constants.get(i) else {
            return false;
        };
        matches!(Constant::decode(slot), Some(Constant::String(_)))
    }

    fn branch(&self, target: Target) -> bool {
        if !self.region.contains(&target.0) {
            return false;
        }
        let Ok(i) = usize::try_from(target.0) else {
            return false;
        };
        let Some(slot) = self.code.get(i) else {
            return false;
        };
        // Declarations run together on entry and must not be replayed individually.
        !matches!(
            Instruction::decode(slot),
            None | Some(Instruction::Declare { .. })
        )
    }
}

/// Compare pool contents for name equality. Different constants can
/// designate equal strings. Meter every scan, including forward references.
struct ModuleVerifier<'a, H> {
    image: &'a mut Image,
    bytes: &'a [u8],
    host: &'a H,
    budget: &'a mut Budget,
}

impl<'a, H: Host> ModuleVerifier<'a, H> {
    fn verify(&mut self) -> Result<(), Fault<H::Error>> {
        let mut group = Group::Closed;
        for index in 0..self.image.sections.module_entries {
            self.budget.check(self.host)?;
            let entry = self.entry(index)?;
            group = self.validate(entry, group)?;
            if let Some((domain, key)) = entry.key() {
                if domain == Domain::Attribute {
                    self.text(key)?;
                } else {
                    self.name(key)?;
                }
                for previous in (0..index).rev() {
                    self.work(1)?;
                    let other = self.entry(previous)?;
                    if domain == Domain::Attribute
                        && !matches!(other, ModuleEntry::Attribute { .. })
                    {
                        break;
                    }
                    if let Some((kind, name)) = other.key()
                        && domain == kind
                        && self.equal(key, name)?
                        && !(entry.is_var() && other.is_var())
                    {
                        return Err(Fault::InvalidState);
                    }
                }
            }
        }
        Ok(())
    }

    fn validate(&mut self, entry: ModuleEntry, group: Group) -> Result<Group, Fault<H::Error>> {
        match entry {
            ModuleEntry::Request { specifier } => {
                self.text(specifier)?;
                Ok(Group::Request)
            }
            ModuleEntry::Attribute { value, .. } => {
                self.text(value)?;
                if group != Group::Request {
                    return Err(Fault::InvalidState);
                }
                Ok(group)
            }
            ModuleEntry::Import { .. } | ModuleEntry::ImportNamespace { .. } => {
                if !matches!(group, Group::Request | Group::Imports) {
                    return Err(Fault::InvalidState);
                }
                if let ModuleEntry::Import { imported, .. } = entry {
                    self.name(imported)?;
                }
                Ok(Group::Imports)
            }
            ModuleEntry::ExportFrom { imported, .. } => {
                self.name(imported)?;
                if !matches!(group, Group::Request | Group::Exports) {
                    return Err(Fault::InvalidState);
                }
                Ok(Group::Exports)
            }
            ModuleEntry::ExportStar | ModuleEntry::ExportNamespace { .. } => {
                if group != Group::Request {
                    return Err(Fault::InvalidState);
                }
                Ok(Group::Closed)
            }
            ModuleEntry::Export { local, .. } => {
                self.name(local)?;
                for index in 0..self.image.sections.module_entries {
                    self.work(1)?;
                    if let Some((Domain::Local, name)) = self.entry(index)?.key()
                        && self.equal(local, name)?
                    {
                        return Ok(Group::Closed);
                    }
                }
                Err(Fault::InvalidState)
            }
            ModuleEntry::Binding { kind, .. } => {
                if !matches!(
                    kind,
                    Declaration::Var | Declaration::Let | Declaration::Const
                ) {
                    return Err(Fault::InvalidState);
                }
                Ok(Group::Closed)
            }
            ModuleEntry::Function { function, .. } => {
                let range = self.image.function(function).ok_or(Fault::InvalidState)?;
                let body = self
                    .bytes
                    .get(range)
                    .and_then(Function::decode)
                    .ok_or(Fault::InvalidState)?;
                if !matches!(
                    body.kind,
                    FunctionKind::Normal
                        | FunctionKind::Async
                        | FunctionKind::Generator
                        | FunctionKind::AsyncGenerator
                ) {
                    return Err(Fault::InvalidState);
                }
                Ok(Group::Closed)
            }
        }
    }

    fn entry(&self, index: u32) -> Result<ModuleEntry, Fault<H::Error>> {
        let range = self
            .image
            .module_entry(ModuleEntryId(index))
            .ok_or(Fault::InvalidState)?;
        self.bytes
            .get(range)
            .and_then(ModuleEntry::decode)
            .ok_or(Fault::InvalidState)
    }

    fn work(&mut self, amount: usize) -> Result<(), Fault<H::Error>> {
        self.budget
            .charge(self.host, Resource::VerifyWork, amount)?;
        self.image.work = self.image.work.checked_add(amount).ok_or(Fault::Overflow)?;
        Ok(())
    }

    fn text(&self, id: ConstantId) -> Result<&'a [u8], Fault<H::Error>> {
        let slot = self.image.constant(id).ok_or(Fault::InvalidState)?;
        let Some(Constant::String(text)) = self.bytes.get(slot).and_then(Constant::decode) else {
            return Err(Fault::InvalidState);
        };
        let range = self.image.text(text).ok_or(Fault::InvalidState)?;
        self.bytes.get(range).ok_or(Fault::Capacity)
    }

    /// Export names are well-formed Unicode. Specifiers and attribute keys
    /// and values need only be strings.
    fn name(&mut self, id: ConstantId) -> Result<(), Fault<H::Error>> {
        let text = self.text(id)?;
        let (units, []) = text.as_chunks::<2>() else {
            return Err(Fault::InvalidState);
        };
        self.work(units.len())?;
        for ch in char::decode_utf16(units.iter().copied().map(u16::from_le_bytes)) {
            self.budget.check(self.host)?;
            if ch.is_err() {
                return Err(Fault::InvalidState);
            }
        }
        Ok(())
    }

    fn equal(&mut self, left: ConstantId, right: ConstantId) -> Result<bool, Fault<H::Error>> {
        if left == right {
            return Ok(true);
        }
        let left = self.text(left)?;
        let right = self.text(right)?;
        if left.len() != right.len() {
            return Ok(false);
        }
        for (a, b) in left.chunks(1024).zip(right.chunks(1024)) {
            self.work(a.len())?;
            if a != b {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Domain {
    Attribute,
    Local,
    Export,
}

#[derive(PartialEq)]
enum Group {
    Closed,
    Request,
    Imports,
    Exports,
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
