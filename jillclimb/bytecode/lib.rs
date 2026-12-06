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

        impl $name {
            const fn encode(self) -> u8 {
                match self {
                    $(Self::$variant => $tag),*
                }
            }

            const fn decode(tag: u8) -> Option<Self> {
                match tag {
                    $($tag => Some(Self::$variant),)*
                    _ => None,
                }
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

    pub fn source(&self) -> Option<&str> {
        let bytes = self.buffer.as_ref().get(..self.source_len())?;
        str::from_utf8(bytes).ok()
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Instruction {
    LoadConstant {
        dst: Register,
        constant: ConstantId,
    },
    Unary {
        dst: Register,
        op: UnaryOp,
        src: Register,
    },
    Binary {
        dst: Register,
        op: BinaryOp,
        left: Register,
        right: Register,
    },
    Return {
        src: Register,
    },
}

impl Instruction {
    fn valid(self, layout: Layout, last: bool) -> bool {
        let register = |id: Register| id.0 < layout.registers;
        match self {
            Self::LoadConstant { dst, constant } => {
                !last && register(dst) && constant.0 < layout.constants
            }
            Self::Unary { dst, src, .. } => !last && register(dst) && register(src),
            Self::Binary {
                dst, left, right, ..
            } => !last && register(dst) && register(left) && register(right),
            Self::Return { src } => register(src),
        }
    }

    fn encode(self, slot: &mut [u8]) -> Option<()> {
        let (opcode, operands) = slot.split_first_chunk_mut::<2>()?;
        let ([first, second, third], []) = operands.as_chunks_mut::<4>() else {
            return None;
        };
        let (tag, sub, a, b, c) = match self {
            Self::LoadConstant { dst, constant } => (0, 0, dst.0, constant.0, 0),
            Self::Unary { dst, op, src } => (1, op.encode(), dst.0, src.0, 0),
            Self::Binary {
                dst,
                op,
                left,
                right,
            } => (2, op.encode(), dst.0, left.0, right.0),
            Self::Return { src } => (3, 0, src.0, 0, 0),
        };
        *opcode = [tag, sub];
        *first = a.to_le_bytes();
        *second = b.to_le_bytes();
        *third = c.to_le_bytes();
        Some(())
    }

    fn decode(slot: &[u8]) -> Option<Self> {
        let (&[tag, sub], operands) = slot.split_first_chunk::<2>()?;
        let ([first, second, third], []) = operands.as_chunks::<4>() else {
            return None;
        };
        let a = u32::from_le_bytes(*first);
        let b = u32::from_le_bytes(*second);
        let c = u32::from_le_bytes(*third);
        Some(match (tag, sub, a, b, c) {
            (0, 0, dst, constant, 0) => Self::LoadConstant {
                dst: Register(dst),
                constant: ConstantId(constant),
            },
            (1, op, dst, src, 0) => Self::Unary {
                dst: Register(dst),
                op: UnaryOp::decode(op)?,
                src: Register(src),
            },
            (2, op, dst, left, right) => Self::Binary {
                dst: Register(dst),
                op: BinaryOp::decode(op)?,
                left: Register(left),
                right: Register(right),
            },
            (3, 0, src, 0, 0) => Self::Return { src: Register(src) },
            _ => return None,
        })
    }
}

operators!(UnaryOp { Plus = 0, Minus = 1, Not = 2, BitNot = 3, Void = 4 });
operators!(BinaryOp { Add = 0, Subtract = 1, Multiply = 2, Divide = 3, Remainder = 4 });

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Register(pub u32);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ConstantId(pub u32);

/// An instruction ordinal, so a jump cannot enter an operand or data.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Target(pub u32);

#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum Constant {
    Undefined,
    Null,
    Boolean(bool),
    Number(f64),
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
            _ => None,
        }
    }
}

/// A fixed-size emission pass. It never exposes partially written code.
pub struct Builder<B> {
    image: Image,
    buffer: B,
    options: CompileOptions,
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
        budget.check(host)?;
        if layout.registers == 0 || layout.instructions == 0 {
            return Err(Fault::InvalidState);
        }
        let image = Image::new(source.len(), layout).ok_or(Fault::Overflow)?;
        budget.charge(host, Resource::BytecodeBytes, image.bytes)?;
        budget.charge(host, Resource::VerifyWork, image.work)?;
        let mut budget = budget.reserve(host, Resource::MemoryBytes, image.bytes)?;
        let mut buffer = {
            let mut operation = budget.reserve(host, Resource::HostOperations, 1)?;
            let storage = host.bytecode_buffer(image.bytes).await;
            operation.check(host)?;
            storage.map_err(Fault::Host)?
        };
        if buffer.as_ref().len() != image.bytes || buffer.as_mut().len() != image.bytes {
            return Err(Fault::Capacity);
        }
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
            constants: 0,
            instructions: 0,
        };
        Ok((builder, budget))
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

    /// Verify the entire final image, including unreachable instructions.
    pub fn finish<H>(self, host: &H, budget: &mut Budget) -> Result<Program<B>, Fault<H::Error>>
    where
        H: Host,
    {
        budget.check(host)?;
        let layout = self.image.layout;
        if self.constants != layout.constants || self.instructions != layout.instructions {
            return Err(Fault::InvalidState);
        }
        let bytes = self.buffer.as_ref();
        let constants = bytes
            .get(self.image.source..self.image.code)
            .ok_or(Fault::Capacity)?;
        for slot in constants.as_chunks::<CONSTANT_BYTES>().0 {
            budget.check(host)?;
            Constant::decode(slot).ok_or(Fault::InvalidState)?;
        }
        let code = bytes
            .get(self.image.code..self.image.bytes)
            .ok_or(Fault::Capacity)?;
        let mut slots = code.as_chunks::<INSTRUCTION_BYTES>().0.iter();
        while let Some(slot) = slots.next() {
            budget.check(host)?;
            let instruction = Instruction::decode(slot).ok_or(Fault::InvalidState)?;
            if !instruction.valid(layout, slots.len() == 0) {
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
    code: usize,
    bytes: usize,
    work: usize,
}

impl Image {
    fn new(source: usize, layout: Layout) -> Option<Self> {
        let constants = usize::try_from(layout.constants).ok()?;
        let instructions = usize::try_from(layout.instructions).ok()?;
        let registers = usize::try_from(layout.registers).ok()?;
        let code = source.checked_add(constants.checked_mul(CONSTANT_BYTES)?)?;
        let bytes = code.checked_add(instructions.checked_mul(INSTRUCTION_BYTES)?)?;
        let work = registers
            .checked_add(constants)?
            .checked_add(instructions)?;
        Some(Self {
            layout,
            source,
            code,
            bytes,
            work,
        })
    }

    fn constant(&self, id: ConstantId) -> Option<Range<usize>> {
        if id.0 >= self.layout.constants {
            return None;
        }
        let offset = usize::try_from(id.0).ok()?.checked_mul(CONSTANT_BYTES)?;
        let start = self.source.checked_add(offset)?;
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
