//@ check-fail
#![no_std]

// A local expect cannot lower the interpreter's unsafe-code lint.
#[expect(unsafe_code)]
//~^ ERROR E0453 expect(unsafe_code) incompatible with previous forbid
pub unsafe fn probe() {}
//~^ ERROR declaration of an `unsafe` function
