//! Recheck the pattern of an unpublished `RegExp` object. The parser's
//! scratch storage belongs to this restore operation and cannot escape.
#![no_std]

use core::pin::pin;

use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_regexp::{Error, PendingSyntax};
use jillclimb_regexp_host::{PatternAccess, PatternExtent};
use jillclimb_snapshot::{Decoder, Reader, SnapshotError};

/// Publish only after both parsing and scratch cleanup succeed.
pub async fn check<H, R>(
    pending: PendingSyntax<'_>,
    host: &H,
    budget: &mut Budget,
    input: &mut Decoder<'_, H, R>,
) -> Result<(), SnapshotError<H::Error, R::Error>>
where
    H: Host + PatternAccess<PatternError = <H as Host>::Error>,
    R: Reader,
{
    input.check()?;
    let flags = pending.flags();
    let extent = PatternExtent::for_pattern(pending.source(), flags, || input.traversal().check())
        .map_err(Fault::widen)?;
    let mut buffer = pin!(extent.reserve(host, budget)).await?;
    let (slots, _) = buffer.view(host).map_err(Fault::widen)?;
    let result = match pending.parse(slots, || input.check()) {
        Ok(checked) => Ok(checked),
        Err(Error::Syntax(_) | Error::InvalidState) => Err(SnapshotError::Invalid),
        Err(Error::Work(e)) => Err(e),
        Err(Error::Capacity) => Err(Fault::Capacity.into()),
        Err(Error::Overflow) => Err(Fault::Overflow.into()),
        Err(Error::Unsupported) => Err(Fault::Unsupported.into()),
    };
    let mut guard = buffer.release();
    input.after_cleanup(guard.poll(host))?;
    result?.publish();
    Ok(())
}
