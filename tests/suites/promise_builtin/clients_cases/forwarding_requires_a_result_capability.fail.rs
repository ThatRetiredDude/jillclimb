//@ check-fail
//@ diagnostic-span: 56..72
use jillclimb_jobs::{Callbacks, Reactions};
pub fn forward(callbacks: Callbacks) -> Reactions {
    Reactions::Then { fulfilled: None, rejected: None, capability: None }
    //~^ ERROR E0308
}
