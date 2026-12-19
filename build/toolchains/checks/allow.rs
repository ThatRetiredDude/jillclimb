//@ check-fail
#![no_std]

// A local allow cannot lower the interpreter's unsafe-code lint.
#[allow(unsafe_code)]
//~^ ERROR E0453 allow(unsafe_code) incompatible with previous forbid
pub unsafe fn probe() {}
//~^ ERROR declaration of an `unsafe` function
