//@ check-fail
//@ diagnostic-span: 5..28
use willclimb::{EqRef, I31};
use willclimb_task::NonNullRef;
pub const fn issue(x: I31, _other: EqRef) -> NonNullRef {
    NonNullRef::I31(_other)
    //~^ ERROR E0308
}
