//@ check-fail
//@ diagnostic-span: 39..53
use jillclimb_number_round::Rounded;
pub fn inspect(n: &mut Rounded<'_>) { n.exponent = 0; }
//~^ ERROR E0616
