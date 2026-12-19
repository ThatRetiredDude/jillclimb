//@ check-fail
//@ diagnostic-span: 13..79
use jillclimb_regexp::{Flags, Work, parse_runtime};
pub fn request(worker: impl Work<Error = ()>) {
    let _ = parse_runtime(&[], Flags::default(), &mut [], || Ok::<(), ()>(()));
    //~^ ERROR E0277
}
