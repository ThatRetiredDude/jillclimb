//! Indexed property operations through the public VM.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ErrorKind, ExecutionError, Policy, Realm, Value, compile,
};

fn cases(programs: &[&str]) {
    for policy in [Policy::default(), Policy::permissive()] {
        for source in programs {
            let program = run(compile(&Local, source, CompileOptions::default(), &policy))
                .unwrap_or_else(|error| panic!("{source} {error:?}"));
            let realm = Realm::new(&Local, &policy);
            assert_eq!(
                run(realm.execute(&program)).unwrap_or_else(|error| panic!("{source} {error:?}")),
                Value::Boolean(true),
                "{source}"
            );
        }
    }
}

/// Canonical numeric names suppress the prototype. Large integer keys
/// whose decimal spelling would change on rounding are ordinary names.
#[test]
fn indices_and_names() {
    cases(&[
        "var a = new Uint8Array(2); a[-0] = 259; a['-0'] = 17; a['00'] = 99; a[0] === 3 && a['-0'] === undefined && a['00'] === 99",
        "var a = new Float32Array(4); a[1] = 7.5; a[1] += 1; a[1] === 8.5 && a[1.25] === undefined",
        "var a = new Int8Array(0); Int8Array.prototype[0] = 19; Int8Array.prototype.NaN = 23; a[0] === undefined && a[NaN] === undefined",
        "var a = new BigUint64Array(1); a[0n] = -1n; a[0] === 18446744073709551615n",
        "var a = new Uint8Array(2); a[9007199254740993n] = 3; a['9007199254740993'] === 3 && a[9007199254740992n] === undefined",
        "var a = new Uint8Array(1); a[-1180591620717411303423n] = 11; a[1180591620717411303424n] = 9; a[-1180591620717411303423n] + a[1180591620717411303424n] === 20",
        "var a = new Uint8Array(3); a[1] = 5; var d = new DataView(a.buffer); d.getUint8(1) === 5 && a.length === 3",
    ]);
}

/// Key and value conversions can shrink, regrow, or detach a buffer.
/// An out-of-bounds write still converts its value and returns the original.
#[test]
fn conversions_recheck_bounds() {
    cases(&[
        "var b = new ArrayBuffer(1, {maxByteLength: 2}); var a = new Uint8Array(b); var v = {valueOf: function(){ b.resize(2); return 7; }}; (a[1] = v) === v && a[1] === 7",
        "var b = new ArrayBuffer(2, {maxByteLength: 2}); var a = new Uint8Array(b); var k = {toString: function(){ b.resize(1); return '1'; }}; a[k] = 11; b.resize(2); a[1] === 0",
        "var b = new ArrayBuffer(1); var a = new Uint8Array(b); var moved; a[0] = {valueOf: function(){ moved=b.transfer(); return 9; }}; a[0] === undefined && new Uint8Array(moved)[0] === 0",
        "var a = new Int16Array(1); var order = ''; var k = {toString:function(){ order += 'k'; return '0'; }}; var v = {valueOf:function(){ order += 'v'; return 7; }}; a[k] = v; order === 'kv' && a[0] === 7",
    ]);
}

/// Guest type errors are observable even for a non-existent index.
#[test]
fn missing_index_conversion_errors() {
    let policy = Policy::default();
    for source in [
        "var a = new BigUint64Array(0); a[0] = 1",
        "var a = new Uint8Array(1); a[-1] = 1n",
        "var a = new Uint8Array(0); a['-0'] = {valueOf: function(){ return 2n; }}",
    ] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let realm = Realm::new(&Local, &policy);
        let Err(ExecutionError::Exception(value)) = run(realm.execute(&program)) else {
            panic!("{source}")
        };
        assert_eq!(realm.error_kind(value).unwrap(), Some(ErrorKind::Type));
    }
}

/// Nested value coercions use explicit guest frames on a small host stack.
#[test]
fn bounded_stack() {
    std::thread::Builder::new().stack_size(128*1024).spawn(|| {
        cases(&["var a = new Uint8Array(1); var n = 350; var v = {valueOf:function () { if (n > 0) { n = n - 1; a[0] = v; } return 17; }}; a[0] = v; a[0] === 17 && n === 0"]);
    }).unwrap().join().unwrap();
}

/// A missed or rejected integer-key write leaves no permanent decimal name.
/// Compare the full guest state to an equivalent numeric index operation.
#[test]
fn transient_integer_keys() {
    use jillclimb_snapshot_examples::{Encoding, Output};
    let policy = Policy::default();
    let compile_script =
        |s: &str| run(compile(&Local, s, CompileOptions::default(), &policy)).unwrap();
    let setup = compile_script("var a = new Uint8Array(1); var k = 123456789123n;");
    let integer = Realm::new(&Local, &policy);
    let number = Realm::new(&Local, &policy);
    let mut left = Output::new(Encoding::Fixed);
    let mut right = Output::new(Encoding::Fixed);
    for (realm, key, out) in [
        (&integer, "k", &mut left),
        (&number, "123456789123", &mut right),
    ] {
        run(realm.execute(&setup)).unwrap();
        let present = compile_script(&format!("a[{key}]"));
        assert_eq!(run(realm.execute(&present)).unwrap(), Value::Undefined);
        let assign = compile_script(&format!("a[{key}] = k"));
        let Err(ExecutionError::Exception(error)) = run(realm.execute(&assign)) else {
            panic!()
        };
        assert_eq!(realm.error_kind(error).unwrap(), Some(ErrorKind::Type));
        realm.snapshot(out).unwrap();
    }
    assert_eq!(left.bytes().len(), right.bytes().len());
    assert!(left.bytes().iter().eq(right.bytes()));
}

/// Indexed deletion fails only for a currently valid element. Ordinary
/// properties, negative zero and keys that detach on conversion differ.
#[test]
fn delete_element() {
    cases(&[
        "let a = new Uint16Array([17]); a['00']=99; !(delete a[0]) && a[0]===17 && delete a['-0'] && delete a['00'] && a['00']===undefined",
        "'use strict'; let a = new Uint8Array(1); try {delete a[-0]; false} catch(e) { e instanceof TypeError && delete a[1] }",
        "let b = new ArrayBuffer(1); let a = new Uint8Array(b); let k = {toString:function () { b.transfer(); return '0'; }}; delete a[k] && a[0] === undefined",
    ]);
}
