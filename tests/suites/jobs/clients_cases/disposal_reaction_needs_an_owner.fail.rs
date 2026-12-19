//@ check-fail
//@ diagnostic-span: 60..83
use jillclimb_jobs::{Disposal, Reactions};
pub fn reaction(owner: Disposal) -> Reactions { Reactions::Dispose(owner.output()) }
//~^ ERROR E0308
