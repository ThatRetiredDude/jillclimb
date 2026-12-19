//@ check-pass
use willclimb::{EqRef, Reference, WrappedId};
pub fn reference(id: WrappedId) -> Reference { Reference::InternalExtern(id) }
