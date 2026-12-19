//! Single-use fuel charges for linear WebAssembly metadata operations.
#![no_std]
#![forbid(unsafe_code)]

use climb_buffer_bytes::LocalWrite;
use willclimb::module::{Import, Metadata, Reader, View};
use willclimb::{Error, Host, Store};

const MODULE_HEADER_BYTES: usize = 8;
const CUSTOM_SECTION: u8 = 0;

/// A single copy of these bytes while the paying store remains borrowed.
pub struct ChargedBytes<'a, 's, H: Host> {
    store: &'a mut Store<'s, H>,
    bytes: &'a [u8],
}

impl<'a, 's, H: Host> ChargedBytes<'a, 's, H> {
    pub async fn new(store: &'a mut Store<'s, H>, bytes: &'a [u8]) -> Result<Self, Error> {
        let fuel = u64::try_from(bytes.len()).map_err(|_| Error::Overflow)?;
        store.charge(fuel).await?;
        Ok(Self { store, bytes })
    }

    pub fn copy_to(self, target: LocalWrite<'_>) -> Result<(), Error> {
        if target.byte_length() != self.bytes.len() {
            return Err(Error::Argument);
        }
        // Acquiring the destination can call the host after the fuel wait.
        self.store.check()?;
        target.into_mut().copy_from_slice(self.bytes);
        Ok(())
    }
}

/// A single forward walk over the validated module whose size was charged.
pub struct CustomSections<'a, 'p, 's, H: Host> {
    reader: Reader<'a>,
    store: &'p mut Store<'s, H>,
}

impl<'a, 'p, 's, H: Host> CustomSections<'a, 'p, 's, H> {
    pub async fn new(store: &'p mut Store<'s, H>, module: &Metadata<'a>) -> Result<Self, Error> {
        let bytes = module.view().bytes;
        let fuel = u64::try_from(bytes.len()).map_err(|_| Error::Overflow)?;
        store.charge(fuel).await?;
        Ok(Self {
            reader: Reader::at(bytes, MODULE_HEADER_BYTES)?,
            store,
        })
    }

    pub fn count(self) -> Result<usize, Error> {
        let mut reader = self.begin()?;
        let mut count = 0_usize;
        while next(&mut reader)?.is_some() {
            count = count.checked_add(1).ok_or(Error::Overflow)?;
        }
        Ok(count)
    }

    pub fn section(self, index: usize) -> Result<Custom<'a>, Error> {
        let mut reader = self.begin()?;
        for _ in 0..index {
            next(&mut reader)?.ok_or(Error::Argument)?;
        }
        let mut section = next(&mut reader)?.ok_or(Error::Argument)?;
        let name = section.byte_string()?;
        let payload = section.remaining();
        Ok(Custom { name, payload })
    }

    fn begin(self) -> Result<Reader<'a>, Error> {
        // The host can cancel while holding a paid walk.
        self.store.check()?;
        Ok(self.reader)
    }
}

pub struct Custom<'a> {
    pub name: &'a [u8],
    pub payload: &'a [u8],
}

/// One compatibility check of a particular import in its own validated view.
pub struct ChargedImport<'a>(&'a View<'a>, &'a Import);

impl<'a> ChargedImport<'a> {
    pub const fn into_parts(self) -> (&'a View<'a>, &'a Import) {
        (self.0, self.1)
    }
}

/// Check every import in one validated view on the same payer. The
/// callback borrows each paid import only for its synchronous inspection.
pub async fn all_imports<H>(
    store: &mut Store<'_, H>,
    module: &Metadata<'_>,
    mut check: impl FnMut(ChargedImport<'_>) -> Result<bool, Error>,
) -> Result<bool, Error>
where
    H: Host,
{
    let view = module.view();
    let mut verdict = Ok(true);
    for import in view.imports {
        let units = import.module.len.checked_add(1).ok_or(Error::Overflow)?;
        let fuel = u64::try_from(units).map_err(|_| Error::Overflow)?;
        store.charge(fuel).await?;
        verdict = check(ChargedImport(view, import));
        if !matches!(verdict, Ok(true)) {
            break;
        }
    }
    // Teardown can either set the stop signal or mask one from inspection.
    store.check()?;
    drop(check);
    store.check()?;
    verdict
}

/// Walk section lengths only, preserving duplicates and original order.
fn next<'a>(reader: &mut Reader<'a>) -> Result<Option<Reader<'a>>, Error> {
    while !reader.done() {
        let id = reader.byte()?;
        let section = reader.section()?;
        if id == CUSTOM_SECTION {
            return Ok(Some(section));
        }
    }
    Ok(None)
}
