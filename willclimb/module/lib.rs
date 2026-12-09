//! Owned WebAssembly source and its immutable, validated module index.
#![no_std]
#![forbid(unsafe_code)]

use willclimb_sections::{Image, Meter};
use willclimb_storage::Storage;

pub use willclimb_decode::{Reader, decode};
pub use willclimb_sections::{Layout, Limits};
pub use willclimb_types::{
    Block, Bounds, Catch, Composite, Control, Data, Element, Error, Export, Field, Func, Global,
    HeapType, Immediate, Import, Init, Instruction, Item, Local, MemArg, Mode, Packed, RefType,
    Span, Table, Type, ValType,
};
pub use willclimb_view::View;

pub struct Module<H: Storage> {
    image: Image<H>,
}

impl<H> Module<H>
where
    H: Storage,
{
    // Embeddings may impose syntactic limits that do not apply to Core.
    pub const fn recursion_groups(&self) -> usize {
        self.image.recursion_groups
    }
    pub const fn max_body_bytes(&self) -> usize {
        self.image.max_body_bytes
    }
    pub const fn max_fixed_array(&self) -> u32 {
        self.image.max_fixed_array
    }
    pub fn view(&self) -> View<'_> {
        self.image.view()
    }
}

pub fn parse_sized<H>(
    host: &H,
    bytes: &[u8],
    limits: Limits,
    layout: &Layout,
) -> Result<Module<H>, Error>
where
    H: Storage,
{
    let mut remaining = limits;
    parse_metered(host, bytes, &mut remaining, layout)
}

/// Report the remaining allowance even when decoding or validation fails.
pub fn parse_metered<H>(
    host: &H,
    bytes: &[u8],
    remaining: &mut Limits,
    layout: &Layout,
) -> Result<Module<H>, Error>
where
    H: Storage,
{
    if !layout.fits(bytes.len()) {
        return Err(Error::Capacity);
    }
    let mut meter = Meter::new(host, *remaining);
    let result = (|| {
        let mut image = Image::read(&mut meter, bytes, layout)?;
        willclimb_validation::validate(&mut meter, &mut image)?;
        meter.charge(0)?;
        Ok(Module { image })
    })();
    *remaining = meter.remaining();
    result
}
