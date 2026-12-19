//@ check-pass
use jillclimb_iterator_state::{Limit, Yielded};
pub fn take(n: Limit) -> Option<Yielded> {
    Some(Yielded::Take(n.decrement()?))
}
