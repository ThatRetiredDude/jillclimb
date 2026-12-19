//@ check-fail
#![no_std]

// Interpreter crates cannot import std explicitly.
extern crate std;
//~^ ERROR E0463 can't find crate for `std`
