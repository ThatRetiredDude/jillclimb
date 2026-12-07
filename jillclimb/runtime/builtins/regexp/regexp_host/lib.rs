//! Storage used by both pattern literals and the `RegExp` constructor.

#![no_std]

use core::convert::Infallible;
use core::future::Future;
use core::num::NonZeroUsize;

use jillclimb_policy::{Fault, Host};
use jillclimb_regexp::capacity;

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

/// Number of scratch slots required for a pattern. Selecting the largest
/// extent lets a single reservation serve all the literals in a program.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct PatternExtent(NonZeroUsize);

impl PatternExtent {
    /// Count UTF-16 code units or use the UTF-8 byte length as an upper bound.
    /// Even an empty pattern needs one slot.
    pub fn for_units(units: usize) -> Result<Self, Fault<Infallible>> {
        let slots = capacity(units)
            .and_then(NonZeroUsize::new)
            .ok_or(Fault::Overflow)?;
        Ok(Self(slots))
    }

    pub const fn slots(self) -> usize {
        self.0.get()
    }

    /// Borrow the entire current view only if it matches the reserved count.
    /// Check again on each borrow, including after the provider's first view.
    pub const fn view(
        self,
        slots: &mut [PatternSlot],
    ) -> Result<&mut [PatternSlot], Fault<Infallible>> {
        if slots.len() != self.slots() {
            return Err(Fault::Capacity);
        }
        Ok(slots)
    }
}
