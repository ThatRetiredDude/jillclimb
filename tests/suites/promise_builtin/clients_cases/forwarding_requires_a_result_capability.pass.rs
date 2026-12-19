//@ check-pass
use jillclimb_jobs::{Callbacks, Reactions};
pub fn forward(callbacks: Callbacks) -> Reactions {
    Reactions::Then { fulfilled: None, rejected: None, capability: callbacks }
}
