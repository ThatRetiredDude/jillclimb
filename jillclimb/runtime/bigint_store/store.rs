//! Canonical integer storage. Only successfully published IDs reach callers.
//! Heap constructors use the private storage library to stage a descriptor
//! or iterator result without making ordinary interning depend on the heap.
#![no_std]

pub use jillclimb_bigint_storage::{
    BigIntHost, BigInts, BoundView, Fuel, IntegerTrace, PendingIntegers, Prepared, Scratch, View,
};
