#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{CompileOptions, Policy, Realm, Value, compile};
use jillclimb_host::{Local, run};

fn expect(source: &str) {
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy))
        .unwrap_or_else(|error| panic!("{source}: {error}"));
    for _ in 0..2 {
        let realm = Realm::new(&Local, &policy);
        let value =
            run(realm.execute(&program)).unwrap_or_else(|error| panic!("{source}: {error}"));
        assert_eq!(value, Value::Boolean(true), "{source}");
    }
}

/// Both kinds of method retain the immutable inner class binding across
/// writes to the outer variable, with independent values in each realm.
#[test]
fn class_capture() {
    expect(include_str!("script_cases/class_capture.js"));
}

/// A named class expression keeps its own name. A method cannot be used as
/// a constructor, and a constructor cannot be called as a method.
#[test]
fn class_entry() {
    expect(include_str!("script_cases/class_entry.js"));
}

/// All computed names see the uninitialized inner binding. A failed class
/// expression leaves its containing binding untouched.
#[test]
fn class_keys() {
    expect(include_str!("script_cases/class_keys.js"));
    expect(include_str!("script_cases/class_keys_2.js"));
}

/// Computed object and class methods keep the actual symbol key and name.
#[test]
fn computed_names() {
    expect(include_str!("script_cases/computed_names.js"));
}

/// Every computed key is evaluated once before any initializer. Static
/// fields and blocks then run in source order and can call later methods.
#[test]
fn static_order() {
    expect(include_str!("script_cases/static_order.js"));
    expect(include_str!("script_cases/static_order_2.js"));
}

/// Static initializers see the inner class binding, their own receiver
/// and an undefined new.target. Variables in separate blocks stay isolated.
#[test]
fn static_scope() {
    expect(include_str!("script_cases/static_scope.js"));
}

/// An abrupt key skips all initializers. An abrupt block skips later
/// initializers without suppressing earlier key effects.
#[test]
fn static_abrupt() {
    expect(include_str!("script_cases/static_abrupt.js"));
    expect(include_str!("script_cases/static_abrupt_2.js"));
    expect(include_str!("script_cases/static_abrupt_3.js"));
}

/// Static fields replace methods even when the method appears later in
/// source. A failed initializer leaves earlier writes on an exposed class.
#[test]
fn static_publication() {
    expect(include_str!("script_cases/static_publication.js"));
}

/// A nested static initializer creates a guest frame at each level
/// while the interpreter uses bounded native stack space.
#[test]
fn nested_static_fields() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = format!(
                include_str!("script_cases/nested_static_fields.js.in"),
                "class { static next = ".repeat(128),
                "; }".repeat(128)
            );
            expect(&source);
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Anonymous field values take the key's name during creation, before
/// nested static code can inspect it. Named expressions keep their binding.
#[test]
fn inferred_field_names() {
    expect(include_str!("script_cases/inferred_field_names.js"));
}
