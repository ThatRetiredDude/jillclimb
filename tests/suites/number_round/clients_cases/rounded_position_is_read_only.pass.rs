//@ check-pass
use jillclimb_number_round::Rounded;
pub fn inspect(n: &mut Rounded<'_>) { let _ = n.exponent(); }
