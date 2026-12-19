//@ check-fail
#![no_std]

// The interpreter forbids unsafe declarations.
pub unsafe fn probe() {}
//~^ ERROR declaration of an `unsafe` function
