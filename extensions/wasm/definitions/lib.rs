//! Standalone JS constructors use ordinary validated Wasm definitions.
//! The same store admission, linking, and snapshot rules apply to both.
#![no_std]
#![forbid(unsafe_code)]

use jillclimb_extension_metadata::{GLOBAL, MEMORY, TABLE, TAG};
use willclimb::{
    Error,
    module::{MemoryBounds, TableBounds},
};

const HEADER: &[u8] = b"\0asm\x01\0\0\0";
const TYPE_SECTION: u8 = 1;
const TABLE_SECTION: u8 = 4;
const MEMORY_SECTION: u8 = 5;
const GLOBAL_SECTION: u8 = 6;
const EXPORT_SECTION: u8 = 7;
const TAG_SECTION: u8 = 13;

const MAXIMUM: u8 = 1;
const SHARED: u8 = 2;
const WIDE: u8 = 4;
const LEB_MORE: u8 = 0x80;
const LEB_BITS: u32 = 7;

pub const I32: u8 = 0x7f;
pub const I64: u8 = 0x7e;
pub const F32: u8 = 0x7d;
pub const F64: u8 = 0x7c;
pub const V128: u8 = 0x7b;
pub const FUNCREF: u8 = 0x70;
pub const EXTERNREF: u8 = 0x6f;
const FUNC_TYPE: u8 = 0x60;
const END: u8 = 0x0b;
const I32_CONST: u8 = 0x41;
const I64_CONST: u8 = 0x42;
const F32_CONST: u8 = 0x43;
const F64_CONST: u8 = 0x44;
const REF_NULL: u8 = 0xd0;

/// Only these two reference types have standalone JS table constructors.
#[derive(Clone, Copy)]
pub struct Element(u8);

impl Element {
    pub const fn parse(code: u8) -> Result<Self, Error> {
        match code {
            FUNCREF | EXTERNREF => Ok(Self(code)),
            _ => Err(Error::Argument),
        }
    }

    pub const fn code(self) -> u8 {
        self.0
    }
}

#[derive(Clone, Copy)]
pub enum Definition<'a> {
    Tag(&'a [u8]),
    Global {
        ty: u8,
        mutable: bool,
    },
    Memory(MemoryBounds),
    Table {
        element: Element,
        bounds: TableBounds,
    },
}

impl<'a> Definition<'a> {
    /// All framing is bounded. Only the tag signature varies in size, and
    /// the parser copies it directly from the guest's metered storage.
    pub fn binary(self, out: &'a mut Section) -> Result<[&'a [u8]; 4], Error> {
        out.len = 0;
        let tail: &[u8] = match self {
            Self::Tag(params) => {
                let count = u64::try_from(params.len()).map_err(|_| Error::Overflow)?;
                let leb_size = (u64::BITS.saturating_sub(count.leading_zeros()))
                    .max(1)
                    .div_ceil(LEB_BITS);
                // Type count, function type, parameters, and empty result vector.
                let size = count
                    .checked_add(u64::from(leb_size))
                    .and_then(|n| n.checked_add(3))
                    .ok_or(Error::Overflow)?;
                out.push(TYPE_SECTION)?;
                out.unsigned(size)?;
                out.push(1)?;
                out.push(FUNC_TYPE)?;
                out.unsigned(count)?;
                return Ok([
                    HEADER,
                    out.bytes()?,
                    params,
                    &[0, TAG_SECTION, 3, 1, 0, 0, EXPORT_SECTION, 4, 1, 0, TAG, 0],
                ]);
            }
            Self::Table { element, bounds } => {
                out.start(TABLE_SECTION)?;
                out.push(element.code())?;
                out.bounds(bounds.minimum(), bounds.maximum(), bounds.wide(), false)?;
                &[EXPORT_SECTION, 4, 1, 0, TABLE, 0]
            }
            Self::Memory(bounds) => {
                out.start(MEMORY_SECTION)?;
                out.bounds(
                    bounds.minimum(),
                    bounds.maximum(),
                    bounds.wide(),
                    bounds.shared(),
                )?;
                &[EXPORT_SECTION, 4, 1, 0, MEMORY, 0]
            }
            Self::Global { ty, mutable } => {
                out.start(GLOBAL_SECTION)?;
                out.push(ty)?;
                out.push(u8::from(mutable))?;
                // Store::new_global replaces the placeholder with the converted JS value.
                let init: &[u8] = match ty {
                    I32 => &[I32_CONST, 0],
                    I64 => &[I64_CONST, 0],
                    F32 => &[F32_CONST, 0, 0, 0, 0],
                    F64 => &[F64_CONST, 0, 0, 0, 0, 0, 0, 0, 0],
                    FUNCREF => &[REF_NULL, FUNCREF],
                    EXTERNREF => &[REF_NULL, EXTERNREF],
                    _ => return Err(Error::Argument),
                };
                for &b in init {
                    out.push(b)?;
                }
                out.push(END)?;
                &[EXPORT_SECTION, 4, 1, 0, GLOBAL, 0]
            }
        };
        out.finish()?;
        Ok([HEADER, out.bytes()?, &[], tail])
    }
}

/// The largest fixed section is a table with two 10-byte bounds.
#[derive(Default)]
pub struct Section {
    bytes: [u8; 25],
    len: usize,
}

impl Section {
    fn bytes(&self) -> Result<&[u8], Error> {
        self.bytes.get(..self.len).ok_or(Error::InvalidState)
    }

    fn push(&mut self, b: u8) -> Result<(), Error> {
        *self.bytes.get_mut(self.len).ok_or(Error::InvalidState)? = b;
        self.len = self.len.checked_add(1).ok_or(Error::Overflow)?;
        Ok(())
    }

    fn unsigned(&mut self, mut n: u64) -> Result<(), Error> {
        while n >= u64::from(LEB_MORE) {
            let [byte, ..] = n.to_le_bytes();
            self.push(byte | LEB_MORE)?;
            n >>= LEB_BITS;
        }
        self.push(u8::try_from(n).map_err(|_| Error::Overflow)?)
    }

    fn bounds(
        &mut self,
        min: u64,
        max: Option<u64>,
        wide: bool,
        shared: bool,
    ) -> Result<(), Error> {
        let flags = if max.is_some() { MAXIMUM } else { 0 }
            | if wide { WIDE } else { 0 }
            | if shared { SHARED } else { 0 };
        self.push(flags)?;
        self.unsigned(min)?;
        if let Some(max) = max {
            self.unsigned(max)?;
        }
        Ok(())
    }

    fn start(&mut self, section: u8) -> Result<(), Error> {
        self.push(section)?;
        self.push(0)?;
        self.push(1)
    }

    fn finish(&mut self) -> Result<(), Error> {
        let len = self.len.checked_sub(2).ok_or(Error::InvalidState)?;
        let [_, size, ..] = &mut self.bytes;
        *size = u8::try_from(len).map_err(|_| Error::Overflow)?;
        Ok(())
    }
}
