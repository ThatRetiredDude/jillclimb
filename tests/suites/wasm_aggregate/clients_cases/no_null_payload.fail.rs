//@ check-fail
//@ diagnostic-span: 5..21
use willclimb_task::NonNullRef;
pub const fn host() -> NonNullRef {
    NonNullRef::Null
    //~^ ERROR E0599
}
