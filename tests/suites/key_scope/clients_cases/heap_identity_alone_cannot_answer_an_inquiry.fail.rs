//@ check-fail
//@ diagnostic-span: 5..31
use jillclimb_heap::{KeyInquiry, PendingGetter};
use jillclimb_key_scope::Retained;
pub fn retain(inquiry: KeyInquiry, _getter: PendingGetter<()>) -> Retained {
    Retained::inquiry(_getter)
    //~^ ERROR E0308
}
