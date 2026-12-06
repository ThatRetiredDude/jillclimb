//! Realm-independent ECMAScript bytecode and its structural verifier.
#![no_std]
#![forbid(unsafe_code)]

use core::future::Future;
use core::ops::Range;

use policy::{Budget, Fault, Host, Reservation, Resource};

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

/// One opcode, up to three ordered words and an optional selector after `;`.
/// Generate both directions from one inventory. Unused storage is always zero.
macro_rules! instructions {
    (@encode u32, $field:ident) => { $field };
    (@encode $ty:ident, $field:ident) => { $field.0 };
    (@decode u32, $word:expr) => { $word };
    (@decode $ty:ident, $word:expr) => { $ty($word) };
    ($($tag:literal => $name:ident $({
        $($field:ident: $ty:ident),* $(; $extra:ident: $selector:ident)?
    })?,)+) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        #[non_exhaustive]
        pub enum Instruction {
            $( $name $( { $( $field: $ty, )* $( $extra: $selector, )? } )?, )+
        }

        impl Instruction {
            fn encode(self, slot: &mut [u8]) -> Option<()> {
                let slot = slot.first_chunk_mut::<INSTRUCTION_BYTES>()?;
                let ([opcode, selector], payload) = slot.split_first_chunk_mut::<2>()?;
                let mut words = payload.as_chunks_mut::<4>().0.iter_mut();
                *selector = 0;
                match self {
                    $( Self::$name $( { $($field,)* $($extra,)? } )? => {
                        *opcode = $tag;
                        $(
                            $( *words.next()? = instructions!(@encode $ty, $field).to_le_bytes(); )*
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
                let slot = slot.first_chunk::<INSTRUCTION_BYTES>()?;
                let (&[opcode, mut selector], payload) = slot.split_first_chunk::<2>()?;
                let mut words = payload.as_chunks::<4>().0.iter().copied().map(u32::from_le_bytes);
                let instruction = match opcode {
                    $( $tag => Self::$name $( {
                        $( $field: instructions!(@decode $ty, words.next()?), )*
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

const INSTRUCTION_BYTES: usize = 14;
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

    pub const fn text_units(&self) -> u32 {
        self.image.units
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

    pub fn constant(&self, id: ConstantId) -> Option<Constant> {
        let slot = self.image.constant(id)?;
        Constant::decode(self.buffer.as_ref().get(slot)?)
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
    pub fn byte_len(self, source_bytes: usize, text_units: u32) -> Option<usize> {
        Some(Image::new(source_bytes, self, text_units)?.bytes)
    }
}

instructions! {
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

operators!(Declaration { Var = 0, Let = 1, Const = 2 });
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

/// Range in the pool of decoded UTF-16 code units.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Text {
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
        Self::with_text(host, budget, source, options, layout, 0).await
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
        budget.check(host)?;
        if layout.registers == 0 || layout.instructions == 0 {
            return Err(Fault::InvalidState);
        }
        let image = Image::new(source.len(), layout, units).ok_or(Fault::Overflow)?;
        budget.charge(host, Resource::BytecodeBytes, image.bytes)?;
        budget.charge(host, Resource::VerifyWork, image.work)?;
        let (mut buffer, mut budget) = budget
            .storage(host, image.bytes, || host.bytecode_buffer(image.bytes))
            .await?;
        let dest = buffer
            .as_mut()
            .get_mut(..image.source)
            .ok_or(Fault::Capacity)?;
        for (part, original) in dest.chunks_mut(1024).zip(source.as_bytes().chunks(1024)) {
            budget.check(host)?;
            // Both slices cover the same number of bytes and start at the
            // same offset, so their final chunks have identical lengths.
            part.copy_from_slice(original);
        }
        let builder = Self {
            image,
            buffer,
            options,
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

    pub fn constant(&mut self, value: Constant) -> Option<ConstantId> {
        let id = ConstantId(self.constants);
        let slot = self.image.constant(id)?;
        value.encode(self.buffer.as_mut().get_mut(slot)?)?;
        self.constants = self.constants.checked_add(1)?;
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
        if self.units != self.image.units
            || self.constants != layout.constants
            || self.instructions != layout.instructions
        {
            return Err(Fault::InvalidState);
        }
        let bytes = self.buffer.as_ref();
        let constants = bytes
            .get(self.image.constants..self.image.code)
            .ok_or(Fault::Capacity)?;
        let (constants, []) = constants.as_chunks::<CONSTANT_BYTES>() else {
            return Err(Fault::InvalidState);
        };
        for slot in constants {
            budget.check(host)?;
            if let Constant::String(text) = Constant::decode(slot).ok_or(Fault::InvalidState)? {
                self.image.text(text).ok_or(Fault::InvalidState)?;
            }
        }
        let code = bytes
            .get(self.image.code..self.image.bytes)
            .ok_or(Fault::Capacity)?;
        let (code, []) = code.as_chunks::<INSTRUCTION_BYTES>() else {
            return Err(Fault::InvalidState);
        };
        let mut verifier = Verifier {
            layout,
            constants,
            code,
            prologue: true,
        };
        let mut slots = code.iter().enumerate();
        while let Some((index, slot)) = slots.next() {
            budget.check(host)?;
            let instruction = Instruction::decode(slot).ok_or(Fault::InvalidState)?;
            if !verifier.valid(instruction, index, slots.len() == 0) {
                return Err(Fault::InvalidState);
            }
        }
        budget.check(host)?;
        Ok(Program {
            image: self.image,
            buffer: self.buffer,
            options: self.options,
        })
    }
}

/// Checked section boundaries. The backing bytes contain only the source,
/// constants and instructions. The VM never reads pointers from them.
struct Image {
    layout: Layout,
    source: usize,
    units: u32,
    constants: usize,
    code: usize,
    bytes: usize,
    work: usize,
}

impl Image {
    fn new(source: usize, layout: Layout, units: u32) -> Option<Self> {
        let constants = usize::try_from(layout.constants).ok()?;
        let instructions = usize::try_from(layout.instructions).ok()?;
        let registers = usize::try_from(layout.registers).ok()?;
        let text_len = usize::try_from(units).ok()?;
        let pool_end = source.checked_add(text_len.checked_mul(2)?)?;
        let code = pool_end.checked_add(constants.checked_mul(CONSTANT_BYTES)?)?;
        let bytes = code.checked_add(instructions.checked_mul(INSTRUCTION_BYTES)?)?;
        let work = registers
            .checked_add(text_len)?
            .checked_add(constants)?
            .checked_add(instructions)?;
        Some(Self {
            layout,
            source,
            units,
            constants: pool_end,
            code,
            bytes,
            work,
        })
    }

    fn text(&self, text: Text) -> Option<Range<usize>> {
        let end = text.start.checked_add(text.len)?;
        if end > self.units {
            return None;
        }
        let offset = |pos| {
            self.source
                .checked_add(usize::try_from(pos).ok()?.checked_mul(2)?)
        };
        Some(offset(text.start)?..offset(end)?)
    }

    fn constant(&self, id: ConstantId) -> Option<Range<usize>> {
        if id.0 >= self.layout.constants {
            return None;
        }
        let offset = usize::try_from(id.0).ok()?.checked_mul(CONSTANT_BYTES)?;
        let start = self.constants.checked_add(offset)?;
        Some(start..start.checked_add(CONSTANT_BYTES)?)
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

struct Verifier<'a> {
    layout: Layout,
    constants: &'a [[u8; CONSTANT_BYTES]],
    code: &'a [[u8; INSTRUCTION_BYTES]],
    prologue: bool,
}

impl Verifier<'_> {
    fn valid(&mut self, instruction: Instruction, index: usize, last: bool) -> bool {
        if last
            && !matches!(
                instruction,
                Instruction::Return { .. } | Instruction::Throw { .. } | Instruction::Jump { .. }
            )
        {
            return false;
        }
        if matches!(instruction, Instruction::Declare { .. }) && !self.prologue {
            return false;
        }
        self.prologue = matches!(
            instruction,
            Instruction::Declare { .. } | Instruction::EnterScope
        );
        let register = |id: Register| id.0 < self.layout.registers;
        match instruction {
            Instruction::LoadConstant { dst, constant } => {
                register(dst) && constant.0 < self.layout.constants
            }
            Instruction::Unary { dst, src, .. } | Instruction::Move { dst, src } => {
                register(dst) && register(src)
            }
            Instruction::Binary {
                dst, left, right, ..
            } => register(dst) && register(left) && register(right),
            Instruction::Return { src } | Instruction::Throw { src } => register(src),
            Instruction::NewObject { dst } | Instruction::NewArray { dst } => register(dst),
            Instruction::GetProperty { dst, object, key } => {
                register(dst) && register(object) && register(key)
            }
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
                    && usize::try_from(target.0).is_ok_and(|end| index < end)
                    && usize::try_from(scopes).is_ok_and(|depth| depth <= index)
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
