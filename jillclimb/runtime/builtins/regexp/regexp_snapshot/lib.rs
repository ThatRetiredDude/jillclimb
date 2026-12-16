//! Recheck the pattern of an unpublished `RegExp` object. The parser's
//! scratch storage belongs to this restore operation and cannot escape.
#![no_std]

use core::pin::pin;

use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_regexp::{Error, Flags};
use jillclimb_regexp_host::{PatternAccess, PatternExtent};
use jillclimb_snapshot::{Decoder, Reader, SnapshotError};

/// Only i/m/s and the Unicode mode affect the compiled pattern. The
/// d/g/y flags affect execution and results. Parse *all* flags before
/// sharing validation so malformed or repeated flags cannot hit a cache.
pub fn key(flags: &[u16]) -> Option<(usize, u8)> {
    let flags = Flags::parse(flags)?;
    let mode = if flags.unicode_sets() {
        2
    } else {
        usize::from(flags.unicode())
    };
    let modifiers = u8::from(flags.ignore_case())
        | (u8::from(flags.multiline()) << 1)
        | (u8::from(flags.dot_all()) << 2);
    Some((mode, 1u8.checked_shl(u32::from(modifiers))?))
}

pub async fn check<H, R>(
    host: &H,
    budget: &mut Budget,
    input: &mut Decoder<'_, H, R>,
    source: &[u16],
    flags: &[u16],
) -> Result<(), SnapshotError<H::Error, R::Error>>
where
    H: Host + PatternAccess<PatternError = <H as Host>::Error>,
    R: Reader,
{
    input.check()?;
    let flags = Flags::parse(flags).ok_or(SnapshotError::Invalid)?;
    let extent = PatternExtent::for_pattern(source, flags, || input.traversal().check())
        .map_err(Fault::widen)?;
    let (mut buffer, mut guard) = pin!(extent.reserve(host, budget)).await?;
    let slots = buffer.as_mut();
    guard.check(host)?;
    let slots = extent.view(slots).map_err(Fault::widen)?;
    let result = match jillclimb_regexp::parse(source, flags, slots, || input.check()) {
        Ok(_) => Ok(()),
        Err(Error::Syntax(_) | Error::InvalidState) => Err(SnapshotError::Invalid),
        Err(Error::Work(e)) => Err(e),
        Err(Error::Capacity) => Err(Fault::Capacity.into()),
        Err(Error::Overflow) => Err(Fault::Overflow.into()),
        Err(Error::Unsupported) => Err(Fault::Unsupported.into()),
    };
    drop(buffer);
    input.after_cleanup(guard.poll(host))?;
    result
}
