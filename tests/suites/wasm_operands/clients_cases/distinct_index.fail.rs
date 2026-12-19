//@ check-fail
//@ diagnostic-span: 48..79
use willclimb::{EqRef, Reference, WrappedId};
pub fn reference(id: WrappedId) -> Reference { Reference::Eq(EqRef::Array(id)) }
//~^ ERROR E0308
