//! Owned WebAssembly source and its immutable, validated module index.
#![no_std]
#![forbid(unsafe_code)]

use core::future::{Future, poll_fn};
use core::pin::pin;
use core::task::{Context, Poll, Waker};

use willclimb_sections::{Image, Meter};
use willclimb_storage::Storage;

pub use willclimb_decode::{Reader, decode};
pub use willclimb_sections::{Funding, Layout, Limits};
pub use willclimb_types::{
    Block, Bounds, Catch, Composite, Control, Data, Element, Error, Export, Field, Func, Global,
    HeapType, Immediate, Import, Init, Instruction, Item, Local, MemArg, Mode, Opcode, PAGE_BYTES,
    Packed, RefType, Span, Table, Type, ValType, opcode,
};
pub use willclimb_view::View;

pub struct Module<H: Storage> {
    image: Image<H>,
    sizes: willclimb_validation::Extents,
    catalog_id: Option<usize>,
}

impl<H> Module<H>
where
    H: Storage,
{
    /// Attach an embedder's stable catalog slot before sharing this module.
    /// The slot is only a lookup hint, not proof of identity or authority.
    pub const fn with_catalog_id(mut self, id: usize) -> Self {
        self.catalog_id = Some(id);
        self
    }

    pub const fn catalog_id(&self) -> Option<usize> {
        self.catalog_id
    }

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
    pub const fn defined_memory_pages(&self) -> u64 {
        self.sizes.defined_pages
    }
    pub const fn defined_table_elements(&self) -> u64 {
        self.sizes.defined_elements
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

struct Standalone;

impl Funding for Standalone {
    fn fund(&mut self, _: usize, _: usize) -> impl Future<Output = Result<(), Error>> + Send {
        poll_fn(|_| Poll::Ready(Ok(())))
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
    // Only the credit provider can suspend. Standalone compilation has
    // the full allowance up front and requires no executor.
    let mut credit = Standalone;
    let task = pin!(parse_funded(host, bytes, remaining, layout, &mut credit));
    match task.poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(result) => result,
        Poll::Pending => Err(Error::Cancelled),
    }
}

/// Check both the per-parse limits and the owning store's credit before
/// doing work. Resume at the exact charge, without replaying the prefix.
pub async fn parse_funded<H>(
    host: &H,
    bytes: &[u8],
    remaining: &mut Limits,
    layout: &Layout,
    funding: &mut impl Funding,
) -> Result<Module<H>, Error>
where
    H: Storage,
{
    parse_parts(host, &[bytes], remaining, layout, funding).await
}

/// Decode a segmented binary in the same owned storage as contiguous source.
pub async fn parse_parts<H>(
    host: &H,
    parts: &[&[u8]],
    remaining: &mut Limits,
    layout: &Layout,
    funding: &mut impl Funding,
) -> Result<Module<H>, Error>
where
    H: Storage,
{
    let mut meter = Meter::new(host, *remaining, funding);
    let result = async {
        let mut image = Image::read(&mut meter, parts, layout).await?;
        let sizes = willclimb_validation::validate(&mut meter, &mut image).await?;
        let module = Module {
            image,
            sizes,
            catalog_id: None,
        };
        if !module.admitted(host) {
            return Err(Error::Disallowed);
        }
        meter.charge(0).await?;
        Ok(module)
    }
    .await;
    *remaining = meter.remaining();
    result
}
