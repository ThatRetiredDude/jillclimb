//! Buffer construction and restore on a host with one-byte block lengths.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;

use jillclimb::{
    CompileOptions, ExecutionError, ExtensionHost, Fault, Host, Policy, Program, Realm,
    SnapshotError, Value, compile,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

macro_rules! small_storage {
    (BufferBytes, $request:ident, $element:ty) => {
        const ADDRESSABLE_BYTES: usize = 255;
        type BufferBytes = Vec<u8>;

        async fn buffer_bytes(&self, count: usize) -> Result<Vec<u8>, Self::Error> {
            let length = u8::try_from(count).expect("unaddressable request");
            if matches!(self, Self::Refuse(size) if count == *size) {
                // The element count overflows the layout before any allocation.
                return Err(Vec::<u16>::new().try_reserve(usize::MAX).unwrap_err());
            }
            jillclimb_host::storage(usize::from(length))
        }
    };
    ($buffer:ident, $request:ident, $element:ty) => {
        jillclimb_host::implement_storage!($buffer, $request, $element);
    };
}

enum Small {
    Ready,
    Refuse(usize),
}

impl Host for Small {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        false
    }
}

impl ExtensionHost for Small {}

jillclimb_host::implement_storage!(Small => small_storage);

fn script(source: &str) -> Program<Vec<u8>> {
    run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap()
}

fn check(source: &str) {
    let program = script(source);
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Small::Ready, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// Inconsistent lengths fail before prototype lookup. A permanently
/// unaddressable block fails after it, even with zero initial bytes.
#[test]
fn constructor_order() {
    let source = include_str!("addressability_cases/constructor_order.js");
    check(source);
}

/// An ordinary initial allocation can fail before the maximum is
/// rejected. Shared construction validates its entire block first.
#[test]
fn initial_allocation_failure() {
    let ordinary = include_str!("addressability_cases/initial_allocation_failure.js");
    check(ordinary);
    let ordinary = script(ordinary);
    let shared = script(include_str!(
        "addressability_cases/initial_allocation_failure_2.js"
    ));
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Small::Refuse(1), &policy);
        assert_eq!(run(realm.execute(&shared)).unwrap(), Value::Boolean(true));
        assert!(matches!(
            run(realm.execute(&ordinary)),
            Err(ExecutionError::Fault(Fault::Host(_)))
        ));
    }
}

/// Typed construction counts bytes. Rejected transfers preserve the
/// source and its aliases. The bound applies separately to each block.
#[test]
fn transfer_and_typed_creation() {
    let source = include_str!("addressability_cases/transfer_and_typed_creation.js");
    check(source);
}

/// A typed copy allocates its backing before rejecting a content type
/// mismatch. An empty iterable passed to `from` has no values to convert.
#[test]
fn typed_copy_allocation_order() {
    check(include_str!(
        "addressability_cases/typed_copy_allocation_order.js"
    ));
    let program = script(include_str!(
        "addressability_cases/typed_copy_allocation_order_2.js"
    ));
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Small::Refuse(8), &policy);
        assert!(matches!(
            run(realm.execute(&program)),
            Err(ExecutionError::Fault(Fault::Host(_)))
        ));
    }
}

/// Restore rechecks live blocks and their maximum on the destination.
/// Detached views require only their historical metadata.
#[test]
fn restore_on_smaller_host() {
    for (source, valid) in [
        (
            include_str!("addressability_cases/restore_on_smaller_host.js"),
            false,
        ),
        (
            include_str!("addressability_cases/restore_on_smaller_host_2.js"),
            false,
        ),
        (
            include_str!("addressability_cases/restore_on_smaller_host_3.js"),
            true,
        ),
        (
            include_str!("addressability_cases/restore_on_smaller_host_4.js"),
            true,
        ),
    ] {
        let program = script(source);
        for policy in [Policy::default(), Policy::permissive()] {
            let live = Realm::new(&Local, &policy);
            let _block = run(live.execute_owned_object(&program)).unwrap().unwrap();
            for encoding in [Encoding::Fixed, Encoding::Varint] {
                let mut stream = Output::new(encoding);
                let checkpoint = live.snapshot(&mut stream).unwrap();
                let result = run(Realm::restore(
                    &Small::Ready,
                    &policy,
                    &checkpoint,
                    &mut stream.input(),
                ));
                if valid {
                    let realm = result.unwrap();
                    let mut copy = Output::new(encoding);
                    realm.snapshot(&mut copy).unwrap();
                    assert_eq!(stream.bytes(), copy.bytes());
                } else {
                    assert!(matches!(result, Err(SnapshotError::Fault(Fault::Overflow))));
                }
            }
        }
    }
}
