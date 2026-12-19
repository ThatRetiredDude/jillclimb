//@ check-pass
use jillclimb_heap::{KeyInquiry, PendingGetter};
use jillclimb_key_scope::Retained;
pub fn retain(inquiry: KeyInquiry, _getter: PendingGetter<()>) -> Retained {
    Retained::inquiry(inquiry)
}
