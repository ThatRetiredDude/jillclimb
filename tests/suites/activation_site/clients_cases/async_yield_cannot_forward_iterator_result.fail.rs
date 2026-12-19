//@ check-fail
//@ diagnostic-span: 29..68
use jillclimb_activation_site::{Site, YieldSource};
use jillclimb_bytecode::{Register, Target};

fn pending(dst: Register, value: Register, returned: Target) -> Site {
    Site::AsyncYield { dst, src: YieldSource::IteratorResult(value), returned }
    //~^ ERROR E0308
}
