//@ check-pass
use willclimb_task::NonNullRef;
pub const fn host() -> NonNullRef {
    NonNullRef::Host(0)
}
