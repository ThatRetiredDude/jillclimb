//! Format-neutral module cache. Wasm bytes are the executable code.
//! Section counts let a cold import allocate each retained index once.
//! Branch targets and type identities are always derived from the code.
#![no_std]
#![forbid(unsafe_code)]

use core::fmt;

use willclimb_module::{Error, Limits, Metadata, Module, ReadError, parse_sized};
use willclimb_storage::Storage;

pub use willclimb_module::Layout as CacheLayout;

/// Bump when the cache format, accepted feature set or execution semantics change.
pub const MODULE_VERSION: u32 = 2;

/// The host encodes and decodes these fields. Bound transport and codec
/// storage separately. No import bindings or execution credit travel
/// with a module.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CacheImage<'a> {
    pub version: u32,
    pub layout: CacheLayout,
    pub bytes: &'a [u8],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CacheError {
    Version,
    Source,
    Layout,
    Module(Error),
}

impl fmt::Display for CacheError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Version => f.write_str("incompatible WebAssembly module version"),
            Self::Source => f.write_str("cache source does not match"),
            Self::Layout => f.write_str("cache section counts do not match"),
            Self::Module(error) => error.fmt(f),
        }
    }
}

impl core::error::Error for CacheError {}

/// Bind bytes and counts to one checked borrow. A later host read could
/// hide part of the index while leaving the source unchanged.
pub const fn export_cache<'a>(metadata: &Metadata<'a>) -> CacheImage<'a> {
    let view = metadata.view();
    CacheImage {
        version: MODULE_VERSION,
        layout: CacheLayout::from_view(view),
        bytes: view.bytes,
    }
}

/// Revalidate the caller's exact bytes under fresh limits. Untrusted
/// counts only guide bounded reservations and must match the result.
pub fn import_cache<H>(
    host: &H,
    bytes: &[u8],
    cache: &CacheImage<'_>,
    mut limits: Limits,
) -> Result<Module<H>, CacheError>
where
    H: Storage,
{
    if cache.version != MODULE_VERSION {
        return Err(CacheError::Version);
    }
    if bytes.len() != cache.bytes.len() {
        return Err(CacheError::Source);
    }
    willclimb_module::check_source(host, bytes).map_err(CacheError::Module)?;
    if !cache.layout.fits(bytes.len()) {
        return Err(CacheError::Layout);
    }
    limits.work = limits
        .work
        .checked_sub(bytes.len())
        .ok_or(CacheError::Module(Error::Limit))?;
    for (source, cached) in bytes.chunks(256).zip(cache.bytes.chunks(256)) {
        if host.cancelled() {
            return Err(CacheError::Module(Error::Cancelled));
        }
        if source != cached {
            return Err(CacheError::Source);
        }
    }
    let module = parse_sized(host, bytes, limits, &cache.layout).map_err(CacheError::Module)?;
    let metadata = module.metadata_for(host).map_err(|cause| {
        CacheError::Module(match cause {
            ReadError::Cancelled => Error::Cancelled,
            ReadError::Extent => Error::Capacity,
        })
    })?;
    if CacheLayout::from_view(metadata.view()) != cache.layout {
        return Err(CacheError::Layout);
    }
    Ok(module)
}
