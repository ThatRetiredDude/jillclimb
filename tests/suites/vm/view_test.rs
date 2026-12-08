//! Buffer observations through the public compiler and execution entry points.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ErrorKind, ExecutionError, Policy, Pristine, Realm, Value, compile,
};

/// Reused code keeps each realm's storage independent. View aliases survive
/// across top-level evaluations without retaining the original source.
#[test]
fn shared_program_independent_buffers() {
    let policy = Policy::default();
    let options = CompileOptions::default();
    let source = String::from(
        "var b = new ArrayBuffer(8); var d = new DataView(b); var t = new Uint32Array(b); t.at(0)",
    );
    let program = run(compile(&Local, &source, options, &policy)).unwrap();
    drop(source);
    let pristine = run(Pristine::new(&Local, &policy)).unwrap();
    let a = Realm::from_template(&Local, &policy, &pristine);
    let b = Realm::from_template(&Local, &policy, &pristine);
    for realm in [&a, &b] {
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(0.0));
    }
    let write = run(compile(
        &Local,
        "d.setUint32(0, 16909060); d.getUint8(2)",
        options,
        &policy,
    ))
    .unwrap();
    let read = run(compile(&Local, "t.at(0)", options, &policy)).unwrap();
    assert_eq!(run(a.execute(&write)).unwrap(), Value::Number(3.0));
    assert_eq!(run(a.execute(&read)).unwrap(), Value::Number(67_305_985.0));
    assert_eq!(run(b.execute(&read)).unwrap(), Value::Number(0.0));
}

/// `BigInt` views reduce writes modulo 2^64 and intern read results in the
/// active realm. Ordinary and shared views use the same primitive conversion.
#[test]
fn script_values() {
    let policy = Policy::default();
    for source in [
        "var b = new SharedArrayBuffer(8); var d = new DataView(b); d.setBigInt64(0, 18446744073709551618n, true); new BigUint64Array(b).at(0) === 2n",
        "var t = Uint8ClampedArray.of(0, 2.5, 3.5); t.at(-1) === 4",
        "var b = new ArrayBuffer(8); var d = new DataView(b); d.setInt8(4, -17); var n = b.transfer(7); new Int8Array(n).at(4) === -17",
        "var t = new Float16Array([1.25, 2.5]); ArrayBuffer.isView(t) && t.at(0) === 1.25",
    ] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy))
            .unwrap_or_else(|e| panic!("{source} {e:?}"));
        let realm = Realm::new(&Local, &policy);
        assert_eq!(
            run(realm.execute(&program)).unwrap_or_else(|e| panic!("{source} {e:?}")),
            Value::Boolean(true),
            "{source}"
        );
    }
}

/// Bounds and type errors are guest exceptions. A rejected write leaves a
/// previously shared byte range intact.
#[test]
fn rejected_writes() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    for (source, kind) in [
        (
            "var b = new ArrayBuffer(4); var d = new DataView(b); d.setUint32(1, 99)",
            ErrorKind::Range,
        ),
        ("d.setBigUint64(4, 1)", ErrorKind::Type),
        ("new Uint16Array(b, 1)", ErrorKind::Range),
    ] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let Err(ExecutionError::Exception(value)) = run(realm.execute(&program)) else {
            panic!("{source}")
        };
        assert_eq!(realm.error_kind(value).unwrap(), Some(kind));
    }
    let program = run(compile(
        &Local,
        "d.getUint32(0)",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(0.0));
}

/// Real interpreter entry, buffer allocation, integer conversion and view
/// construction fit on a small native stack with either policy.
#[test]
fn bounded_stack() {
    std::thread::Builder::new().stack_size(128*1024).spawn(|| {
        for policy in [Policy::default(),Policy::permissive()] {
            let source="var b = new ArrayBuffer(16); var d = new DataView(b); d.setBigInt64(8, '-18446744073709551617', true); var c = new BigUint64Array(new BigUint64Array(b)); c.at(-1) === 18446744073709551615n";
            let program=run(compile(&Local,source,CompileOptions::default(),&policy)).unwrap();
            let realm=Realm::new(&Local,&policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
        }
    }).unwrap().join().unwrap();
}
