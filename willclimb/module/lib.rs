//! Owned WebAssembly source and its immutable, validated module index.
#![no_std]
#![forbid(unsafe_code)]

use core::future::{Future, poll_fn};
use core::pin::pin;
use core::task::{Context, Poll, Waker};

use climb_identity::{Issuer, Stamp};
use willclimb_sections::Meter;
use willclimb_storage::{EmbeddingLimits, Storage};
use willclimb_validation::Validated;

pub use willclimb_decode::{Reader, decode};
pub use willclimb_sections::{AdmissionError, Funding, Layout, Limits, ReadError};
pub use willclimb_types::{
    Access, Block, BranchTargets, Catch, Composite, Control, Data, Element, Error, Export, Field,
    Func, Global, GlobalInit, HeapType, Immediate, Import, Inheritance, Init, Instruction, Item,
    Local, MemArg, Memory, MemoryBounds, MemoryPages, Mode, Opcode, PAGE_BYTES, Packed, RefType,
    Span, Table, TableBounds, TableElements, TableInit, Type, ValType, opcode,
};
pub use willclimb_validation::Definitions;
pub use willclimb_view::View;

/// Stable module storage shares one identity issuer across all arenas of
/// this host type. An associated constant prevents switching issuers.
pub trait CatalogHost: Storage {
    const RETENTIONS: &'static Retentions;
}

pub struct Module<H: Storage> {
    code: Validated<H, CatalogSlot>,
}

impl<H> Module<H>
where
    H: Storage,
{
    /// The host chooses stable storage and can return a reference from any
    /// catalog, including a previous attempt at this index. Publish only
    /// the module supplied to this invocation.
    pub fn retain<'a, E>(
        mut self,
        index: usize,
        store: impl FnOnce(Self) -> Result<&'a Self, E>,
    ) -> Result<&'a Self, RetentionError<E>>
    where
        Self: 'a,
        H: CatalogHost,
    {
        let issuer = &H::RETENTIONS.0;
        let identity = issuer.issue().ok_or(RetentionError::Exhausted)?;
        self.code.assign_slot(CatalogSlot {
            index,
            serial: identity.stamp(),
        });
        let stored = store(self).map_err(RetentionError::Host)?;
        let slot = stored.code.slot().ok_or(RetentionError::Mismatch)?;
        if slot.index != index || !identity.matches(issuer, slot.serial) {
            return Err(RetentionError::Mismatch);
        }
        Ok(stored)
    }

    pub const fn catalog_id(&self) -> Option<usize> {
        match self.code.slot() {
            Some(slot) => Some(slot.index),
            None => None,
        }
    }

    // Embeddings may impose syntactic limits that do not apply to Core.
    pub const fn recursion_groups(&self) -> u32 {
        self.code.image().header().recursion_groups
    }
    pub const fn max_body_bytes(&self) -> u32 {
        self.code.image().header().max_body_bytes
    }
    pub const fn max_fixed_array(&self) -> u32 {
        self.code.image().header().max_fixed_array
    }
    pub const fn defined_memories(&self) -> &Definitions<MemoryPages> {
        &self.code.sizes().memories
    }
    pub const fn defined_tables(&self) -> &Definitions<TableElements> {
        &self.code.sizes().tables
    }

    /// Borrow validated sections outside a live request.
    pub fn metadata(&self) -> Option<Metadata<'_>> {
        self.code.checked_view().map(Metadata)
    }

    /// Reflect on complete sections under the requesting host's stop signal.
    /// Instance limits do not restrict access to a compiled module's metadata.
    pub fn metadata_for(&self, host: &H) -> Result<Metadata<'_>, ReadError> {
        self.metadata_with_peer(host, || false)
    }

    /// Paired capture must observe both engines during the same borrow.
    pub fn metadata_with_peer(
        &self,
        host: &H,
        peer: impl FnMut() -> bool,
    ) -> Result<Metadata<'_>, ReadError> {
        self.code.image().admitted_view(host, peer).map(Metadata)
    }

    /// A module may be shared with a store whose host has stricter limits.
    /// Bind the limits to the actual slices that the instance will retain.
    pub fn checked_image(&self, host: &H) -> Result<CheckedImage<'_>, AdmissionError> {
        let (view, limits) = self.declarations(host)?;
        if let Some(limit) = limits {
            let sizes = self.code.sizes();
            let fits = usize::try_from(sizes.initial_table_elements)
                .is_ok_and(|n| n <= limit.table_elements)
                && usize::try_from(sizes.initial_memory_pages)
                    .is_ok_and(|n| n <= limit.memory_pages);
            if !fits {
                return Err(AdmissionError::InitialSize);
            }
        }
        Ok(CheckedImage {
            view,
            catalog_id: self.catalog_id(),
        })
    }

    /// Compilation only needs the declaration limits. Admission must also
    /// check initial storage against the same limits borrowed here.
    fn declarations<'h>(
        &self,
        host: &'h H,
    ) -> Result<(View<'_>, Option<&'h EmbeddingLimits>), AdmissionError> {
        let Metadata(v) = self.metadata_for(host)?;
        let limits = host.limits();
        if host.cancelled() {
            return Err(AdmissionError::Cancelled);
        }
        let Some(limit) = limits else {
            return Ok((v, None));
        };
        let sizes = self.code.sizes();
        let fits = v.bytes.len() <= limit.module_bytes
            && v.types.len() <= limit.types
            && v.funcs.len() <= limit.functions
            && v.imports.len() <= limit.imports
            && v.exports.len() <= limit.exports
            && v.globals.len() <= limit.globals
            && v.tags.len() <= limit.tags
            && v.data.len() <= limit.data_segments
            && v.tables.len() <= limit.tables
            && v.memories.len() <= limit.memories
            && sizes.initial_table_elements <= limit.table_minimum
            && usize::try_from(self.max_body_bytes()).is_ok_and(|n| n <= limit.function_bytes)
            && self.max_fixed_array() <= limit.fixed_array_elements
            && usize::try_from(self.recursion_groups()).is_ok_and(|n| n <= limit.recursion_groups)
            && sizes.subtype_depth <= limit.subtype_depth
            && sizes.parameters <= limit.parameters
            && sizes.results <= limit.results
            && sizes.struct_fields <= limit.struct_fields
            && sizes.locals <= limit.locals
            && sizes.declared_memory_pages <= limit.declared_memory_pages
            && sizes.segment_elements <= limit.segment_elements;
        fits.then_some((v, Some(limit)))
            .ok_or(AdmissionError::Limit)
    }
}

/// The binary and section indexes at their frozen extents.
/// As at admission, the host must preserve the contents of these buffers.
pub struct Metadata<'a>(View<'a>);

impl<'a> Metadata<'a> {
    pub const fn view(&self) -> &View<'a> {
        &self.0
    }
}

/// A single borrow of the compiled image under the embedding's module limits.
/// No backing buffers are consulted again when the instance is registered.
pub struct CheckedImage<'a> {
    view: View<'a>,
    catalog_id: Option<usize>,
}

impl<'a> CheckedImage<'a> {
    pub const fn view(&self) -> View<'a> {
        self.view
    }

    pub const fn catalog_id(&self) -> Option<usize> {
        self.catalog_id
    }
}

/// The serial occupies the optional slot's discriminant word on 64-bit
/// targets. Only the index is persisted. Restore issues fresh serials.
struct CatalogSlot {
    index: usize,
    serial: Stamp,
}

/// A host-owned serial issuer. A failed admission also retires its serial.
pub struct Retentions(Issuer);

impl Retentions {
    pub const fn new() -> Self {
        Self(Issuer::new())
    }
}

impl Default for Retentions {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug)]
pub enum RetentionError<E> {
    Host(E),
    Exhausted,
    Mismatch,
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
/// Successful charges and reservations reduce the per-parse allowance
/// immediately, even if the host later abandons a parked parse.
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
    pin!(parse_parts(host, &[bytes], remaining, layout, funding)).await
}

/// Decode borrowed pieces while retaining and validating one owned binary.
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
    let meter = Meter::new(host, remaining, funding);
    let code = pin!(Validated::read(meter, parts, layout)).await?;
    let module = Module { code };
    module.declarations(host).map_err(|failure| match failure {
        AdmissionError::Cancelled => Error::Cancelled,
        AdmissionError::Extent => Error::Capacity,
        AdmissionError::Limit | AdmissionError::InitialSize => Error::Disallowed,
    })?;
    // Lending the final image or limits can itself stop the host.
    if host.cancelled() {
        return Err(Error::Cancelled);
    }
    Ok(module)
}

/// Both cache import and validation must reject a stopped source before
/// requesting limits. A policy callback can clear or raise the stop.
pub fn check_source(host: &impl Storage, bytes: &[u8]) -> Result<(), Error> {
    willclimb_sections::check_extent(host, bytes.len())
}
