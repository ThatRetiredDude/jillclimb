//! Buffer construction and restore on a host with one-byte block lengths.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, ExtensionHost, Fault, Host, Policy, Program, Realm,
    SnapshotError, Value, compile,
};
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
    let source = "
        const marker={}, target=new Proxy(function(){}, {get(t,k){throw marker}});
        function check(C){
            try{Reflect.construct(C,[256,{maxByteLength: 255}],target);return false}
            catch(e){if(!(e instanceof RangeError))throw e}
            try{Reflect.construct(C,[0,{maxByteLength: 256}],target);return false}
            catch(e){if(e!==marker)throw e}
            try{new C(0,{maxByteLength: 256});return false}
            catch(e){if(!(e instanceof RangeError))throw e}
            try{new C(256);return false}
            catch(e){return e instanceof RangeError}
        }
        check(ArrayBuffer) && check(SharedArrayBuffer)";
    check(source);
}

/// An ordinary initial allocation can fail before the maximum is
/// rejected. Shared construction validates its entire block first.
#[test]
fn initial_allocation_failure() {
    let ordinary = "try{new ArrayBuffer(1,{maxByteLength: 256})}catch(e){e instanceof RangeError}";
    check(ordinary);
    let ordinary = script(ordinary);
    let shared = script(
        "try{new SharedArrayBuffer(1,{maxByteLength: 256})}catch(e){e instanceof RangeError}",
    );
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
    let source = "
        const b=new ArrayBuffer(1,{maxByteLength: 255}), a=new Uint8Array(b);
        a[0]=17; b.resize(255);
        const s=new SharedArrayBuffer(0,{maxByteLength: 255});
        s.grow(255);
        function range(f){try{f()}catch(e){return e instanceof RangeError}return false}
        range(()=>b.transferToFixedLength(256)) && !b.detached && a[0]===17
            && a.length===255 && s.byteLength===255 && new Uint16Array(127).byteLength===254
            && range(()=>new Uint16Array(128)) && range(()=>Uint32Array.from({length: 64}))";
    check(source);
}

/// A typed copy allocates its backing before rejecting a content type
/// mismatch. An empty iterable passed to `from` has no values to convert.
#[test]
fn typed_copy_allocation_order() {
    check(
        "function rejected(n,kind){
            try{new BigInt64Array(new Uint8Array(n))}
            catch(e){return e instanceof kind}
            return false;
        }
        rejected(32,RangeError) && rejected(31,TypeError) && rejected(0,TypeError)
            && BigInt64Array.from(new Uint8Array(0)).length===0",
    );
    let program = script("try{new BigInt64Array(new Uint8Array(1))}catch(e){true}");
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
        ("new ArrayBuffer(0,{maxByteLength: 256})", false),
        ("new SharedArrayBuffer(256)", false),
        ("new Uint8Array(255)", true),
        ("new ArrayBuffer(256).transfer(0)", true),
    ] {
        let program = script(source);
        for policy in [Policy::default(), Policy::permissive()] {
            let live = Realm::new(&Local, &policy);
            run(live.execute(&program)).unwrap();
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
