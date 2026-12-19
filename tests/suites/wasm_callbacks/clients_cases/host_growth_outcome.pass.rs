//@ check-pass
use willclimb::{Growth, Value};
pub fn failed(g: Growth) -> bool { matches!(g, Growth::Refused) }
