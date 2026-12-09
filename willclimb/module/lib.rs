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
    if !layout.fits(bytes.len()) {
        return Err(Error::Capacity);
    }
    let mut meter = Meter::new(host, limits);
    let mut image = Image::read(&mut meter, bytes, layout)?;
    willclimb_validation::validate(&mut meter, &mut image)?;
    meter.charge(0)?;
    Ok(Module { image })
}
