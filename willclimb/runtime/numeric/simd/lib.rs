//! Portable WebAssembly Core SIMD. Each relaxed operation chooses a
//! deterministic result independently of the host's instruction set.
#![no_std]
#![forbid(unsafe_code)]

use climb_float::low_word;
use willclimb_real::{Binary, Float, Integer, Unary};
use willclimb_value::{Trap, Value};

use self::Width::{Byte, Double, Half, Word};

#[derive(Clone, Copy)]
enum Width {
    Byte,
    Half,
    Word,
    Double,
}

impl Width {
    const fn bits(self) -> u32 {
        match self {
            Self::Byte => 8,
            Self::Half => 16,
            Self::Word => 32,
            Self::Double => 64,
        }
    }

    const fn lanes(self) -> u32 {
        match self {
            Self::Byte => 16,
            Self::Half => 8,
            Self::Word => 4,
            Self::Double => 2,
        }
    }

    const fn mask(self) -> u64 {
        u64::MAX.unbounded_shr(64_u32.wrapping_sub(self.bits()))
    }

    const fn signed(self, bits: u64) -> i64 {
        let shift = 64_u32.wrapping_sub(self.bits());
        bits.cast_signed().wrapping_shl(shift).wrapping_shr(shift)
    }

    fn saturate(self, n: i64, signed: bool) -> u64 {
        if signed {
            let max = (self.mask() >> 1).cast_signed();
            n.clamp(!max, max).cast_unsigned()
        } else {
            n.max(0).cast_unsigned().min(self.mask())
        }
    }

    fn map(self, mut f: impl FnMut(u32) -> Result<u64, Trap>) -> Result<Value, Trap> {
        let mut vector = Vector(0);
        for lane in 0..self.lanes() {
            vector.insert(self, lane, f(lane)?);
        }
        Ok(vector.value())
    }
}

/// Wasm numbers lanes from the low byte of the little-endian bit string.
#[derive(Clone, Copy)]
struct Vector(u128);

impl Vector {
    fn from(value: Value) -> Result<Self, Trap> {
        Ok(Self(u128::from_le_bytes(value.v128()?)))
    }

    const fn value(self) -> Value {
        Value::V128(self.0.to_le_bytes())
    }

    const fn get(self, width: Width, lane: u32) -> u64 {
        let bits = self.0.unbounded_shr(lane.wrapping_mul(width.bits()));
        let [b0, b1, b2, b3, b4, b5, b6, b7, ..] = bits.to_le_bytes();
        u64::from_le_bytes([b0, b1, b2, b3, b4, b5, b6, b7]) & width.mask()
    }

    const fn signed(self, width: Width, lane: u32) -> i64 {
        width.signed(self.get(width, lane))
    }

    fn insert(&mut self, width: Width, lane: u32, bits: u64) {
        let shift = lane.wrapping_mul(width.bits());
        let mask = u128::from(width.mask()).unbounded_shl(shift);
        self.0 = (self.0 & !mask) | (u128::from(bits).unbounded_shl(shift) & mask);
    }

    fn replace(mut self, width: Width, lane: u32, bits: u64) -> Result<Value, Trap> {
        if lane >= width.lanes() {
            return Err(Trap::InvalidState);
        }
        self.insert(width, lane, bits);
        Ok(self.value())
    }

    const fn extract(self, width: Width, lane: u32) -> Result<u64, Trap> {
        if lane >= width.lanes() {
            return Err(Trap::InvalidState);
        }
        Ok(self.get(width, lane))
    }

    fn swizzle(self, indices: Self) -> Value {
        let bytes = self.0.to_le_bytes();
        Value::V128(
            indices
                .0
                .to_le_bytes()
                .map(|i| bytes.get(usize::from(i)).copied().unwrap_or(0)),
        )
    }

    fn shuffle(self, other: Self, mut indices: [u8; 16]) -> Result<Value, Trap> {
        let left = self.0.to_le_bytes();
        let right = other.0.to_le_bytes();
        for i in &mut indices {
            let index = usize::from(*i);
            let byte = if index < 16 {
                left.get(index)
            } else {
                right.get(index.wrapping_sub(16))
            };
            *i = *byte.ok_or(Trap::InvalidState)?;
        }
        Ok(Value::V128(indices))
    }
}

pub fn execute(
    op: u32,
    lane: u32,
    shuffle: [u8; 16],
    mut pop: impl FnMut() -> Result<Value, Trap>,
) -> Result<Value, Trap> {
    // These relaxed instructions permit the ordinary SIMD result.
    let op = match op {
        0x100 => 0x0e,
        0x101 => 0xf8,
        0x102 => 0xf9,
        0x103 => 0xfc,
        0x104 => 0xfd,
        0x109..=0x10c => 0x52,
        0x10d => 0xe8,
        0x10e => 0xe9,
        0x10f => 0xf4,
        0x110 => 0xf5,
        0x111 => 0x82,
        _ => op,
    };
    match op {
        0x0d | 0x0e => {
            let b = Vector::from(pop()?)?;
            let a = Vector::from(pop()?)?;
            if op == 0x0d {
                a.shuffle(b, shuffle)
            } else {
                Ok(a.swizzle(b))
            }
        }
        0x0f..=0x22 => lanes(op, lane, pop),
        0x23..=0x4c | 0xd6..=0xdb => {
            let b = Vector::from(pop()?)?;
            compare_lanes(op, Vector::from(pop()?)?, b)
        }
        0x4d..=0x53 => bitwise(op, pop),
        0x5e | 0x5f | 0xf8..=0xff => convert(op, Vector::from(pop()?)?),
        0x67..=0x6a | 0x74 | 0x75 | 0x7a | 0x94 | 0xe0..=0xf7 | 0x105..=0x108 => float(op, pop),
        0x65 | 0x66 | 0x85 | 0x86 => {
            let b = Vector::from(pop()?)?;
            narrow(op, Vector::from(pop()?)?, b)
        }
        0x7c..=0x7f => pairwise(op, Vector::from(pop()?)?),
        0x87..=0x8a | 0xa7..=0xaa | 0xc7..=0xca | 0x9c..=0x9f | 0xbc..=0xbf | 0xdc..=0xdf => {
            extend(op, pop)
        }
        0xba | 0x112 | 0x113 => dot(op, pop),
        0x60..=0xdf => integer(op, pop),
        _ => Err(Trap::InvalidState),
    }
}

fn lanes(op: u32, lane: u32, mut pop: impl FnMut() -> Result<Value, Trap>) -> Result<Value, Trap> {
    let value = pop()?;
    let (width, bits) = match op {
        0x0f | 0x17 => (Byte, u64::from(value.i32()?.cast_unsigned())),
        0x10 | 0x1a => (Half, u64::from(value.i32()?.cast_unsigned())),
        0x11 | 0x1c => (Word, u64::from(value.i32()?.cast_unsigned())),
        0x12 | 0x1e => (Double, value.i64()?.cast_unsigned()),
        0x13 | 0x20 => (Word, u64::from(value.f32()?.to_bits())),
        0x14 | 0x22 => (Double, value.f64()?.to_bits()),
        _ => {
            let vector = Vector::from(value)?;
            return Ok(match op {
                0x15 | 0x16 | 0x18 | 0x19 => {
                    let width = if op < 0x18 { Byte } else { Half };
                    let raw = vector.extract(width, lane)?;
                    let bits = if matches!(op, 0x15 | 0x18) {
                        width.signed(raw).cast_unsigned()
                    } else {
                        raw
                    };
                    Value::I32(low_word(bits).cast_signed())
                }
                0x1b => Value::I32(low_word(vector.extract(Word, lane)?).cast_signed()),
                0x1d => Value::I64(vector.extract(Double, lane)?.cast_signed()),
                0x1f => Value::F32(low_word(vector.extract(Word, lane)?)),
                0x21 => Value::F64(vector.extract(Double, lane)?),
                _ => return Err(Trap::InvalidState),
            });
        }
    };
    if op <= 0x14 {
        width.map(|_| Ok(bits))
    } else {
        Vector::from(pop()?)?.replace(width, lane, bits)
    }
}

/// Sign extension preserves unsigned ordering too, provided that both
/// operands originated in lanes of the same width.
pub const fn compare(op: u32, a: i64, b: i64) -> Result<bool, Trap> {
    let (x, y) = (a.cast_unsigned(), b.cast_unsigned());
    Ok(match op {
        0 => a == b,
        1 => a != b,
        2 => a < b,
        3 => x < y,
        4 => a > b,
        5 => x > y,
        6 => a <= b,
        7 => x <= y,
        8 => a >= b,
        9 => x >= y,
        _ => return Err(Trap::InvalidState),
    })
}

fn compare_lanes(op: u32, a: Vector, b: Vector) -> Result<Value, Trap> {
    let (width, test, float) = match op {
        0x23..=0x2c => (Byte, op.wrapping_sub(0x23), None),
        0x2d..=0x36 => (Half, op.wrapping_sub(0x2d), None),
        0x37..=0x40 => (Word, op.wrapping_sub(0x37), None),
        0x41..=0x46 => (Word, op.wrapping_sub(0x41), Some(Float::Single)),
        0x47..=0x4c => (Double, op.wrapping_sub(0x47), Some(Float::Double)),
        0xd6 | 0xd7 => (Double, op.wrapping_sub(0xd6), None),
        // i64x2 omits the four unsigned ordering tests.
        0xd8..=0xdb => (Double, op.wrapping_sub(0xd7).wrapping_mul(2), None),
        _ => return Err(Trap::InvalidState),
    };
    width.map(|i| {
        let result = if let Some(shape) = float {
            let x = shape.decode(a.get(width, i));
            let y = shape.decode(b.get(width, i));
            willclimb_real::compare(test, x, y)?
        } else {
            compare(test, a.signed(width, i), b.signed(width, i))?
        };
        Ok(if result { u64::MAX } else { 0 })
    })
}

fn bitwise(op: u32, mut pop: impl FnMut() -> Result<Value, Trap>) -> Result<Value, Trap> {
    let last = Vector::from(pop()?)?.0;
    let result = match op {
        0x4d => !last,
        0x4e => Vector::from(pop()?)?.0 & last,
        0x4f => Vector::from(pop()?)?.0 & !last,
        0x50 => Vector::from(pop()?)?.0 | last,
        0x51 => Vector::from(pop()?)?.0 ^ last,
        0x52 => {
            let right = Vector::from(pop()?)?.0;
            let left = Vector::from(pop()?)?.0;
            (left & last) | (right & !last)
        }
        0x53 => return Ok(Value::I32(i32::from(last != 0))),
        _ => return Err(Trap::InvalidState),
    };
    Ok(Vector(result).value())
}

fn integer(op: u32, mut pop: impl FnMut() -> Result<Value, Trap>) -> Result<Value, Trap> {
    let width = match op {
        0x60..=0x7f => Byte,
        0x80..=0x9f => Half,
        0xa0..=0xbf => Word,
        0xc0..=0xdf => Double,
        _ => return Err(Trap::InvalidState),
    };
    // The four groups of integer opcodes repeat every 32 positions.
    let kind = op & 31;
    let last = pop()?;
    if (0x0b..=0x0d).contains(&kind) {
        let shift = last.i32()?.cast_unsigned() & width.bits().wrapping_sub(1);
        let vector = Vector::from(pop()?)?;
        return width.map(|i| {
            let value = vector.get(width, i);
            Ok(match kind {
                0x0b => value.wrapping_shl(shift),
                0x0c => width.signed(value).wrapping_shr(shift).cast_unsigned(),
                _ => value.wrapping_shr(shift),
            })
        });
    }
    let right = Vector::from(last)?;
    match kind {
        0 => return width.map(|i| Ok(right.signed(width, i).unsigned_abs())),
        1 => return width.map(|i| Ok(right.get(width, i).wrapping_neg())),
        2 if op == 0x62 => return width.map(|i| Ok(u64::from(right.get(width, i).count_ones()))),
        3 => {
            return Ok(Value::I32(i32::from(
                (0..width.lanes()).all(|i| right.get(width, i) != 0),
            )));
        }
        4 => {
            let mut mask = 0;
            for i in 0..width.lanes() {
                mask |= i32::from(right.signed(width, i) < 0).wrapping_shl(i);
            }
            return Ok(Value::I32(mask));
        }
        _ => (),
    }
    integer_binary(op, width, Vector::from(pop()?)?, right)
}

fn integer_binary(op: u32, width: Width, left: Vector, right: Vector) -> Result<Value, Trap> {
    let kind = op & 31;
    width.map(|i| {
        let x = left.get(width, i);
        let y = right.get(width, i);
        let a = width.signed(x);
        let b = width.signed(y);
        Ok(match kind {
            2 if op == 0x82 => {
                let rounded = a.wrapping_mul(b).wrapping_add(1 << 14) >> 15;
                width.saturate(rounded, true)
            }
            0x0e => x.wrapping_add(y),
            0x0f if op <= 0x8f => width.saturate(a.wrapping_add(b), true),
            0x10 if op <= 0x90 => x.wrapping_add(y).min(width.mask()),
            0x11 => x.wrapping_sub(y),
            0x12 if op <= 0x92 => width.saturate(a.wrapping_sub(b), true),
            0x13 if op <= 0x93 => x.saturating_sub(y),
            0x15 => x.wrapping_mul(y),
            0x16 => a.min(b).cast_unsigned(),
            0x17 => x.min(y),
            0x18 => a.max(b).cast_unsigned(),
            0x19 => x.max(y),
            0x1b if op <= 0x9b => x.wrapping_add(y).wrapping_add(1) >> 1,
            _ => return Err(Trap::InvalidState),
        })
    })
}

fn narrow(op: u32, left: Vector, right: Vector) -> Result<Value, Trap> {
    let (wide, narrow) = if op < 0x80 {
        (Half, Byte)
    } else {
        (Word, Half)
    };
    let signed = op & 1 != 0;
    narrow.map(|i| {
        // The input is signed even for unsigned saturation.
        let x = if i < wide.lanes() {
            left.signed(wide, i)
        } else {
            right.signed(wide, i.wrapping_sub(wide.lanes()))
        };
        Ok(narrow.saturate(x, signed))
    })
}

fn pairwise(op: u32, vector: Vector) -> Result<Value, Trap> {
    let (narrow, wide) = if op < 0x7e {
        (Byte, Half)
    } else {
        (Half, Word)
    };
    let read = |i| {
        let x = vector.get(narrow, i);
        if op & 1 == 0 {
            narrow.signed(x).cast_unsigned()
        } else {
            x
        }
    };
    wide.map(|i| {
        let first = i.wrapping_mul(2);
        Ok(read(first).wrapping_add(read(first.wrapping_add(1))))
    })
}

fn extend(op: u32, mut pop: impl FnMut() -> Result<Value, Trap>) -> Result<Value, Trap> {
    let (narrow, wide) = match op {
        0x87..=0x9f => (Byte, Half),
        0xa7..=0xbf => (Half, Word),
        0xc7..=0xdf => (Word, Double),
        _ => return Err(Trap::InvalidState),
    };
    let mul = op & 31 >= 0x1c;
    let variant = if mul { op & 3 } else { op.wrapping_sub(7) & 3 };
    let base = if variant & 1 == 0 { 0 } else { wide.lanes() };
    let read = |v: Vector, i: u32| {
        let x = v.get(narrow, base.wrapping_add(i));
        if variant & 2 == 0 {
            narrow.signed(x).cast_unsigned()
        } else {
            x
        }
    };
    let right = Vector::from(pop()?)?;
    if mul {
        let left = Vector::from(pop()?)?;
        wide.map(|i| Ok(read(left, i).wrapping_mul(read(right, i))))
    } else {
        wide.map(|i| Ok(read(right, i)))
    }
}

fn dot(op: u32, mut pop: impl FnMut() -> Result<Value, Trap>) -> Result<Value, Trap> {
    // Choose signed products with wrapping additions. The add variant
    // accumulates four products at the destination width.
    let (source, dest, count, acc) = match op {
        0xba => (Half, Word, 2, Vector(0)),
        0x112 => (Byte, Half, 2, Vector(0)),
        0x113 => (Byte, Word, 4, Vector::from(pop()?)?),
        _ => return Err(Trap::InvalidState),
    };
    let right = Vector::from(pop()?)?;
    let left = Vector::from(pop()?)?;
    dest.map(|i| {
        let mut sum = acc.signed(dest, i);
        for offset in 0..count {
            let lane = i.wrapping_mul(count).wrapping_add(offset);
            let product = left
                .signed(source, lane)
                .wrapping_mul(right.signed(source, lane));
            sum = sum.wrapping_add(product);
        }
        Ok(sum.cast_unsigned())
    })
}

fn float(op: u32, mut pop: impl FnMut() -> Result<Value, Trap>) -> Result<Value, Trap> {
    let (width, shape) = match op {
        0x67..=0x6a | 0xe0..=0xeb | 0x105 | 0x106 => (Word, Float::Single),
        0x74 | 0x75 | 0x7a | 0x94 | 0xec..=0xf7 | 0x107 | 0x108 => (Double, Float::Double),
        _ => return Err(Trap::InvalidState),
    };
    let last = Vector::from(pop()?)?;
    let unary = match op {
        0x67 | 0x74 => Some(Unary::Ceil),
        0x68 | 0x75 => Some(Unary::Floor),
        0x69 | 0x7a => Some(Unary::Trunc),
        0x6a | 0x94 => Some(Unary::Nearest),
        0xe0 | 0xec => Some(Unary::Abs),
        0xe1 | 0xed => Some(Unary::Neg),
        0xe3 | 0xef => Some(Unary::Sqrt),
        _ => None,
    };
    if let Some(kind) = unary {
        return width.map(|i| Ok(shape.unary(kind, last.get(width, i))));
    }
    let left = Vector::from(pop()?)?;
    let kind = match op {
        0xe4 | 0xf0 => Binary::Add,
        0xe5 | 0xf1 => Binary::Sub,
        0xe6 | 0xf2 => Binary::Mul,
        0xe7 | 0xf3 => Binary::Div,
        0xe8 | 0xf4 => Binary::Min,
        0xe9 | 0xf5 => Binary::Max,
        0xea | 0xf6 => Binary::PMin,
        0xeb | 0xf7 => Binary::PMax,
        0x105..=0x108 => {
            let first = Vector::from(pop()?)?;
            // The unfused result is always permitted.
            return width.map(|i| {
                let a = first.get(width, i);
                let a = if op & 1 == 0 {
                    shape.unary(Unary::Neg, a)
                } else {
                    a
                };
                let product = shape.binary(Binary::Mul, a, left.get(width, i));
                Ok(shape.binary(Binary::Add, product, last.get(width, i)))
            });
        }
        _ => return Err(Trap::InvalidState),
    };
    width.map(|i| Ok(shape.binary(kind, left.get(width, i), last.get(width, i))))
}

fn convert(op: u32, input: Vector) -> Result<Value, Trap> {
    match op {
        0x5e => Word.map(|i| {
            if i >= Double.lanes() {
                return Ok(0);
            }
            Ok(Float::Single.encode(Float::Double.decode(input.get(Double, i))))
        }),
        0x5f => Double.map(|i| Ok(Float::Double.encode(Float::Single.decode(input.get(Word, i))))),
        0xf8 | 0xf9 | 0xfc | 0xfd => {
            let int = if op & 1 == 0 {
                Integer::I32
            } else {
                Integer::U32
            };
            let (width, shape) = if op < 0xfc {
                (Word, Float::Single)
            } else {
                (Double, Float::Double)
            };
            Word.map(|i| {
                if i >= width.lanes() {
                    return Ok(0);
                }
                int.trunc(shape.decode(input.get(width, i)), true)
            })
        }
        0xfa | 0xfb | 0xfe | 0xff => {
            let (width, shape) = if op < 0xfe {
                (Word, Float::Single)
            } else {
                (Double, Float::Double)
            };
            let signed = op & 1 == 0;
            width.map(|i| {
                let bits = if signed {
                    input.signed(Word, i).cast_unsigned()
                } else {
                    input.get(Word, i)
                };
                Ok(shape.convert(bits, signed))
            })
        }
        _ => Err(Trap::InvalidState),
    }
}
