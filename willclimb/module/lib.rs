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
    sizes: willclimb_validation::Extents,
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

    /// A module may be shared with a store whose host has stricter limits.
    pub fn admitted(&self, host: &H) -> bool {
        let Some(limit) = host.limits() else {
            return true;
        };
        let v = self.view();
        v.bytes.len() <= limit.module_bytes
            && v.types.len() <= limit.types
            && v.funcs.len() <= limit.functions
            && v.imports.len() <= limit.imports
            && v.exports.len() <= limit.exports
            && v.globals.len() <= limit.globals
            && v.tags.len() <= limit.tags
            && v.data.len() <= limit.data_segments
            && v.tables.len() <= limit.tables
            && v.memories.len() <= limit.memories
            && self.sizes.initial_table_elements <= limit.table_minimum
            && self.max_body_bytes() <= limit.function_bytes
            && self.max_fixed_array() <= limit.fixed_array_elements
            && self.recursion_groups() <= limit.recursion_groups
            && self.sizes.subtype_depth <= limit.subtype_depth
            && self.sizes.parameters <= limit.parameters
            && self.sizes.results <= limit.results
            && self.sizes.struct_fields <= limit.struct_fields
            && self.sizes.locals <= limit.locals
            && self.sizes.declared_memory_pages <= limit.declared_memory_pages
            && self.sizes.segment_elements <= limit.segment_elements
    }

    /// Live size limits apply at instantiation, independently of validity.
    pub fn fits_instance(&self, host: &H) -> bool {
        let Some(limit) = host.limits() else {
            return true;
        };
        usize::try_from(self.sizes.initial_table_elements).is_ok_and(|n| n <= limit.table_elements)
            && usize::try_from(self.sizes.initial_memory_pages)
                .is_ok_and(|n| n <= limit.memory_pages)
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
    if host
        .limits()
        .is_some_and(|limit| bytes.len() > limit.module_bytes)
    {
        return Err(Error::Disallowed);
    }
    if !layout.fits(bytes.len()) {
        return Err(Error::Capacity);
    }
    let mut meter = Meter::new(host, *remaining);
    let result = (|| {
        let mut image = Image::read(&mut meter, bytes, layout)?;
        let sizes = willclimb_validation::validate(&mut meter, &mut image)?;
        let module = Module { image, sizes };
        if !module.admitted(host) {
            return Err(Error::Disallowed);
        }
        meter.charge(0)?;
        Ok(module)
    })();
    *remaining = meter.remaining();
    result
}
