//! Recheck the pattern of an unpublished `RegExp` object. The parser's
//! scratch storage belongs to this restore operation and cannot escape.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use policy::{Budget, Fault};
use regexp::{Error, Flags};
use regexp_host::PatternHost;
use snapshot::{Decoder, Reader, SnapshotError};

pub async fn check<H, R>(
    host: &H,
    budget: &mut Budget,
    input: &mut Decoder<'_, H, R>,
    source: &[u16],
    flags: &[u16],
) -> Result<(), SnapshotError<H::Error, R::Error>>
where
    H: PatternHost,
    R: Reader,
{
    input.work(flags.len())?;
    let flags = Flags::parse(flags).ok_or(SnapshotError::Invalid)?;
    let count = regexp::capacity(source.len()).ok_or(Fault::Overflow)?;
    input.work(count)?;
    let (mut buffer, mut guard) =
        pin!(budget.storage(host, count, || host.regexp_pattern(count))).await?;
    let slots = buffer.as_mut();
    guard.check(host)?;
    if slots.len() != count {
        return Err(Fault::Capacity.into());
    }
    let result = match regexp::parse(source, flags, slots, || input.work(1)) {
        Ok(_) => Ok(()),
        Err(Error::Syntax | Error::InvalidState) => Err(SnapshotError::Invalid),
        Err(Error::Work(e)) => Err(e),
        Err(Error::Capacity) => Err(Fault::Capacity.into()),
        Err(Error::Overflow) => Err(Fault::Overflow.into()),
        Err(Error::Unsupported) => Err(Fault::Unsupported.into()),
    };
    drop(buffer);
    guard.check(host)?;
    result
}
