//! Substituting an equally sized integer table at public realm boundaries.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::collections::TryReserveError;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, ExtensionHost, Fault, Host, Policy, Realm, SnapshotError,
    Value, compile,
};
use jillclimb_snapshot_examples::{Encoding, Output};

macro_rules! storage {
    (BigIntBuffer, bigint_buffer, $element:ty) => {
        type BigIntBuffer = Words;

        async fn bigint_buffer(&self, count: usize) -> Result<Words, TryReserveError> {
            let data = jillclimb_host::storage(count)?;
            self.0.live.fetch_add(1, Relaxed);
            Ok(Words(data, Arc::clone(&self.0)))
        }
    };
    ($buffer:ident, $request:ident, $element:ty) => {
        jillclimb_host::implement_storage!($buffer, $request, $element);
    };
}

#[derive(Default)]
struct Services(Arc<Views>);

impl Host for Services {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        false
    }
}

impl ExtensionHost for Services {}
jillclimb_host::implement_storage!(Services => storage);

#[derive(Default)]
struct Views {
    substitute: AtomicBool,
    observed: AtomicBool,
    live: AtomicUsize,
}

struct Words(Vec<u32>, Arc<Views>);

impl AsRef<[u32]> for Words {
    fn as_ref(&self) -> &[u32] {
        if self.1.substitute.load(Relaxed) && self.0 == [2, 5] {
            self.1.observed.store(true, Relaxed);
            return &[2, 19];
        }
        &self.0
    }
}

impl AsMut<[u32]> for Words {
    fn as_mut(&mut self) -> &mut [u32] {
        &mut self.0
    }
}

impl Drop for Words {
    fn drop(&mut self) {
        self.1.live.fetch_sub(1, Relaxed);
    }
}

/// A plausible replacement for a retained `BigInt` must fail outside guest
/// catch in execution and prevent publication on export or restore.
#[test]
fn rejects_switched_table_and_retries_from_original_bytes() {
    let compile_script = |source| {
        run(compile(
            &Local,
            source,
            CompileOptions::default(),
            &Policy::default(),
        ))
        .unwrap()
    };
    let populate = compile_script("var o = { n: 5n }, alias = o; o.n === 5n");
    let resume = compile_script("try { alias === o && Number(alias.n) } catch (e) { -1 }");
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let host = Services::default();
            let realm = Realm::new(&host, &policy);
            assert_eq!(run(realm.execute(&populate)).unwrap(), Value::Boolean(true));
            assert_eq!(host.0.live.load(Relaxed), 1);
            let mut saved = Output::new(encoding);
            let checkpoint = realm.snapshot(&mut saved).unwrap();
            host.0.substitute.store(true, Relaxed);
            assert!(matches!(
                realm.snapshot(&mut Output::new(encoding)),
                Err(SnapshotError::Fault(Fault::Capacity))
            ));
            assert!(host.0.observed.swap(false, Relaxed));
            assert!(matches!(
                run(realm.execute(&resume)),
                Err(ExecutionError::Fault(Fault::Capacity))
            ));
            assert!(host.0.observed.swap(false, Relaxed));
            drop(realm);
            assert_eq!(host.0.live.load(Relaxed), 0);
            assert!(matches!(
                run(Realm::restore(
                    &host,
                    &policy,
                    &checkpoint,
                    &mut saved.input()
                )),
                Err(SnapshotError::Fault(Fault::Capacity))
            ));
            assert!(host.0.observed.swap(false, Relaxed));
            assert_eq!(host.0.live.load(Relaxed), 0);
            host.0.substitute.store(false, Relaxed);
            let restored = run(Realm::restore(
                &host,
                &policy,
                &checkpoint,
                &mut saved.input(),
            ))
            .unwrap();
            assert_eq!(run(restored.execute(&resume)).unwrap(), Value::Number(5.0));
            drop(restored);
            assert_eq!(host.0.live.load(Relaxed), 0);
        }
    }
}

/// A negative power-of-two base and odd exponent preserve sign, all
/// zero words and left-to-right coercion in an ordinary realm.
#[test]
fn signed_binary_power() {
    let program = run(compile(
        &Local,
        "let order = '';
         let base = { valueOf() { order += 'b'; return -4294967296n; } };
         let exponent = { valueOf() { order += 'e'; return 513n; } };
         let power = base ** exponent;
         order === 'be' && power",
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let realm = Realm::new(&host, &policy);
        let Value::BigInt(id) = run(realm.execute(&program)).unwrap() else {
            panic!("missing power");
        };
        realm
            .with_bigint(id, |negative, words| {
                let (last, zeros) = words.split_last().unwrap();
                assert!(negative);
                assert_eq!(*last, 1);
                assert_eq!(zeros.len(), 513);
                assert!(zeros.iter().all(|&word| word == 0));
            })
            .unwrap();
        assert_eq!(host.0.live.load(Relaxed), 1);
        drop(realm);
        assert_eq!(host.0.live.load(Relaxed), 0);
    }
}

/// A dense odd exponent crosses several square sizes and multiplies
/// by the original signed base after its last square.
#[test]
fn dense_power() {
    let program = run(compile(
        &Local,
        "(-3n) ** 131073n",
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let realm = Realm::new(&host, &policy);
        let Value::BigInt(id) = run(realm.execute(&program)).unwrap() else {
            panic!("missing power");
        };
        realm
            .with_bigint(id, |negative, words| {
                assert!(negative);
                assert_eq!(words.len(), 6493);
                assert_eq!(words.first(), Some(&0x75b8_0003));
                assert_eq!(words.last(), Some(&3));
                for prime in [1_000_000_007u64, 1_000_000_009, 4_294_967_291] {
                    let mut expected = 1;
                    for _ in 0..131_073 {
                        expected = expected * 3 % prime;
                    }
                    let mut observed = 0;
                    for &word in words.iter().rev() {
                        observed = ((observed << 32) | u64::from(word)) % prime;
                    }
                    assert_eq!(observed, expected);
                }
            })
            .unwrap();
        assert_eq!(host.0.live.load(Relaxed), 1);
        drop(realm);
        assert_eq!(host.0.live.load(Relaxed), 0);
    }
}
