//@ check-fail
//@ diagnostic-span: 24..25
use jillclimb_iterator_state::{Limit, Yielded};
pub fn take(n: Limit) -> Option<Yielded> {
    Some(Yielded::Take(n))
    //~^ ERROR E0308
}
