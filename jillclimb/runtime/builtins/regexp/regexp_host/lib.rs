//! Storage used by both pattern literals and the `RegExp` constructor.

#![forbid(unsafe_code)]
#![no_std]

use core::future::Future;

use jillclimb_policy::Host;

pub use jillclimb_regexp::Slot as PatternSlot;

/// Pattern records and temporary nesting frames. The two views must expose
/// the same initialized slots. Dropping the buffer releases the reservation.
pub trait PatternHost: Host {
    type PatternBuffer: AsRef<[PatternSlot]> + AsMut<[PatternSlot]> + Send;

    fn regexp_pattern(
        &self,
        slots: usize,
    ) -> impl Future<Output = Result<Self::PatternBuffer, Self::Error>> + Send;
}
