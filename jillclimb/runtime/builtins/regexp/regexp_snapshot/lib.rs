//! Recheck the pattern of an unpublished `RegExp` object. The parser's
//! scratch storage belongs to this restore operation and cannot escape.
#![no_std]

use core::pin::pin;

use jillclimb_policy::{Budget, Fault};
use jillclimb_regexp::{Error, Flags};
use jillclimb_regexp_host::{PatternExtent, PatternHost};
use jillclimb_snapshot::{Decoder, Reader, SnapshotError};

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
    let extent = PatternExtent::for_units(source.len()).map_err(Fault::widen)?;
    let count = extent.slots();
    input.work(count)?;
    let (mut buffer, mut guard) =
        pin!(budget.storage(host, count, move || host.regexp_pattern(count))).await?;
    let slots = buffer.as_mut();
    guard.check(host)?;
    let slots = extent.view(slots).map_err(Fault::widen)?;
    let result = match jillclimb_regexp::parse(source, flags, slots, || input.work(1)) {
        Ok(_) => Ok(()),
        Err(Error::Syntax | Error::InvalidBackreference | Error::InvalidState) => {
            Err(SnapshotError::Invalid)
        }
        Err(Error::Work(e)) => Err(e),
        Err(Error::Capacity) => Err(Fault::Capacity.into()),
        Err(Error::Overflow) => Err(Fault::Overflow.into()),
        Err(Error::Unsupported) => Err(Fault::Unsupported.into()),
    };
    drop(buffer);
    input.after_cleanup(guard.poll(host))?;
    result
}
