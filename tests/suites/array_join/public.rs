#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{CompileOptions, Policy, Realm, Value, compile};
use jillclimb_host::{Local, run};

fn check(source: &str) {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|e| panic!("{source} failed compilation with {e}"));
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let value =
            run(realm.execute(&program)).unwrap_or_else(|e| panic!("{source} failed with {e}"));
        assert_eq!(value, Value::Boolean(true), "{source}");
    }
}

/// Join reads live elements after separator conversion, including
/// inherited data. Absent and nullish elements contribute empty fields.
#[test]
fn join() {
    check(include_str!("public_cases/join.js"));
    check(include_str!("public_cases/join_2.js"));
    check(include_str!("public_cases/join_3.js"));
    check(include_str!("public_cases/join_4.js"));
    check(include_str!("public_cases/join_5.js"));
}

/// Array string conversion calls the live join method with zero arguments.
/// A non-callable join falls back to the original object tag operation.
#[test]
fn to_string() {
    check(include_str!("public_cases/to_string.js"));
    check(include_str!("public_cases/to_string_2.js"));
    check(include_str!("public_cases/to_string_3.js"));
}

/// Null and invalid typed receivers fail before separator conversion.
/// A symbolic separator fails even for an empty array.
#[test]
fn join_conversion_errors() {
    check(include_str!("public_cases/join_conversion_errors.js"));
}

/// A join getter is sampled once per conversion. The callable case returns
/// its result untouched. Only the non-callable case reads the object tag.
#[test]
fn live_join_getter() {
    check(include_str!("public_cases/live_join_getter.js"));
}

/// Nullish receivers fail before locale access. Replacing the global
/// `TypeError` binding cannot change the error's intrinsic prototype.
#[test]
fn nullish_locale_receiver() {
    check(include_str!("public_cases/nullish_locale_receiver.js"));
}

/// Locale result coercion runs before the next indexed read, even when both
/// ordinary conversion methods are needed to produce a primitive.
#[test]
fn locale_result_order() {
    check(include_str!("public_cases/locale_result_order.js"));
}

/// A missing method, non-callable method or Symbol result aborts conversion.
/// A throwing getter preserves the exact guest exception.
#[test]
fn locale_method_errors() {
    check(include_str!("public_cases/locale_method_errors.js"));
}

/// Locale conversion passes both locale arguments, preserves the receiver,
/// and stringifies method results even when the result is nullish.
#[test]
fn locales() {
    check(include_str!("public_cases/locales.js"));
    check(include_str!("public_cases/locales_2.js"));
}

/// Element Get reads through holes in index order after converting the separator.
/// Earlier conversions can change later properties on the same receiver.
#[test]
fn intercepted_elements() {
    check(include_str!("public_cases/intercepted_elements.js"));
}

/// A revoked proxy throws in the fallback. The method is looked up
/// before the intrinsic tag, even if the public methods are replaced.
#[test]
fn intercepted_join_method() {
    check(include_str!("public_cases/intercepted_join_method.js"));
}

/// An inherited join method receives the same wrapper observed by its trap.
#[test]
fn intercepted_wrapper() {
    check(include_str!("public_cases/intercepted_wrapper.js"));
}

/// A boxed receiver retains changes made by an inherited getter. Sparse
/// iteration visits an own undefined field and skips the next missing field.
#[test]
fn live_wrapper_fields() {
    check(include_str!("public_cases/live_wrapper_fields.js"));
}

/// Locale method lookup and invocation pass the original primitive receiver
/// to an inherited interceptor and the two ECMA-402 arguments to the method.
#[test]
fn intercepted_locale_method() {
    check(include_str!("public_cases/intercepted_locale_method.js"));
}

/// An abrupt Get stops traversal before the next index. Nested calls retain
/// the outer join's work values without retaining native call frames.
#[test]
fn abrupt_and_nested_elements() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| check(include_str!("public_cases/abrupt_and_nested_elements.js")))
        .unwrap()
        .join()
        .unwrap();
}

/// Typed methods use intrinsic length even with a conflicting property.
/// Borrowed Array methods use that property but read the same live bytes.
#[test]
fn typed_length_and_indices() {
    check(include_str!("public_cases/typed_length_and_indices.js"));
    check(include_str!("public_cases/typed_length_and_indices_2.js"));
}

/// The typed locale method uses the internal length. Borrowing the Array
/// method reads public length once and includes trailing empty fields.
#[test]
fn borrowed_locale_length() {
    check(include_str!("public_cases/borrowed_locale_length.js"));
}

/// Separator conversion can resize or detach a validated view. A second
/// invocation rejects the now-detached receiver before converting again.
#[test]
fn typed_separator_effects() {
    check(include_str!("public_cases/typed_separator_effects.js"));
    check(include_str!("public_cases/typed_separator_effects_2.js"));
}

/// Locale invocations receive each primitive, locales and options. Later
/// reads see earlier writes, and missing elements skip the locale call.
#[test]
fn typed_locale_effects() {
    check(include_str!("public_cases/typed_locale_effects.js"));
    check(include_str!("public_cases/typed_locale_effects_2.js"));
}

/// A nested join retains its caller's work window. Reloading the same
/// bytecode under a restrictive frame limit still stops outside guest catch.
#[test]
fn nested_storage() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = include_str!("public_cases/nested_storage.js");
            let program = run(compile(
                &Local,
                source,
                CompileOptions::default(),
                &Policy::default(),
            ))
            .unwrap();
            let mut limited = Policy::permissive();
            limited.set(jillclimb::Resource::Frames, jillclimb::Limit::Finite(8));
            assert!(matches!(
                run(Realm::new(&Local, &limited).execute(&program)),
                Err(jillclimb::ExecutionError::Fault(
                    jillclimb::Fault::Exhausted(jillclimb::Resource::Frames)
                ))
            ));
            assert_eq!(
                run(Realm::new(&Local, &Policy::permissive()).execute(&program)).unwrap(),
                Value::Boolean(true)
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Each view samples its own length before a resize. Fixed out-of-bounds
/// views expose no indices and regrowth zeros the discarded range.
#[test]
fn resized_typed_elements() {
    let probe = include_str!("public_cases/resized_typed_elements.js");
    for kind in [
        "Int8Array",
        "Uint8Array",
        "Uint8ClampedArray",
        "Int16Array",
        "Uint16Array",
        "Int32Array",
        "Uint32Array",
        "Float16Array",
        "Float32Array",
        "Float64Array",
        "BigInt64Array",
        "BigUint64Array",
    ] {
        check(&format!(
            include_str!("public_cases/resized_typed_elements.js.in"),
            probe = probe,
            kind = kind
        ));
    }
}
