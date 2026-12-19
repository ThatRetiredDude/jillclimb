//@ check-fail
#![no_std]

// Interpreter crates cannot import alloc explicitly.
extern crate alloc;
//~^ ERROR E0463 can't find crate for `alloc`
