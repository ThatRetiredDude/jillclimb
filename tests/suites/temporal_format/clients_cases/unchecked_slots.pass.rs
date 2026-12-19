//@ check-pass
use jillclimb_temporal::{Slots, Temporal};
use jillclimb_temporal_format::{MAX_UNITS, Options, format};
pub fn render(s: Slots, out: &mut [u16; MAX_UNITS]) -> Option<&[u16]> {
    format(Temporal::new(s)?, Options::default(), out)
}
