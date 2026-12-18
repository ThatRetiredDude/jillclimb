//! Indexed property operations through the public VM.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{CompileOptions, ErrorKind, ExecutionError, Policy, Realm, Value, compile};
use jillclimb_host::{Local, run};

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
        include_str!("cases/indices_and_names.js"),
        include_str!("cases/indices_and_names_2.js"),
        include_str!("cases/indices_and_names_3.js"),
        include_str!("cases/indices_and_names_4.js"),
        include_str!("cases/indices_and_names_5.js"),
        include_str!("cases/indices_and_names_6.js"),
        include_str!("cases/indices_and_names_7.js"),
    ]);
}

/// Key and value conversions can shrink, regrow, or detach a buffer.
/// An out-of-bounds write still converts its value and returns the original.
#[test]
fn conversions_recheck_bounds() {
    cases(&[
        include_str!("cases/conversions_recheck_bounds.js"),
        include_str!("cases/conversions_recheck_bounds_2.js"),
        include_str!("cases/conversions_recheck_bounds_3.js"),
        include_str!("cases/conversions_recheck_bounds_4.js"),
    ]);
}

/// Guest type errors are observable even for a non-existent index.
#[test]
fn missing_index_conversion_errors() {
    let policy = Policy::default();
    for source in [
        include_str!("cases/missing_index_conversion_errors.js"),
        include_str!("cases/missing_index_conversion_errors_2.js"),
        include_str!("cases/missing_index_conversion_errors_3.js"),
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
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            cases(&[include_str!("cases/bounded_stack.js")]);
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A missed or rejected integer-key write leaves no permanent decimal name.
/// Compare the full guest state to an equivalent numeric index operation.
#[test]
fn transient_integer_keys() {
    use jillclimb_snapshot_examples::{Encoding, Output};
    let policy = Policy::default();
    let compile_script =
        |s: &str| run(compile(&Local, s, CompileOptions::default(), &policy)).unwrap();
    let setup = compile_script(include_str!("cases/transient_integer_keys.js"));
    let integer = Realm::new(&Local, &policy);
    let number = Realm::new(&Local, &policy);
    let mut left = Output::new(Encoding::Fixed);
    let mut right = Output::new(Encoding::Fixed);
    for (realm, key, out) in [
        (&integer, "k", &mut left),
        (&number, "123456789123", &mut right),
    ] {
        run(realm.execute(&setup)).unwrap();
        let present = compile_script(&format!(
            include_str!("cases/transient_integer_keys.js.in"),
            key = key
        ));
        assert_eq!(run(realm.execute(&present)).unwrap(), Value::Undefined);
        let assign = compile_script(&format!(
            include_str!("cases/transient_integer_keys_2.js.in"),
            key = key
        ));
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
        include_str!("cases/delete_element.js"),
        include_str!("cases/delete_element_2.js"),
        include_str!("cases/delete_element_3.js"),
    ]);
}
