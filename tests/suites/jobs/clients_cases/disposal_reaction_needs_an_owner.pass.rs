//@ check-pass
use jillclimb_jobs::{Disposal, Reactions};
pub fn reaction(owner: Disposal) -> Reactions { Reactions::Dispose(owner) }
