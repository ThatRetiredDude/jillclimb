//! String operations through the public compilation and execution interface.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::thread;

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, ValueHandle,
    compile,
};
use jillclimb_host::{Local, run};

/// Fresh realms reuse immutable bytecode after source disposal. Unpaired
/// surrogates survive replacement, splitting, locale casing and normalization.
#[test]
fn text_across_realms() {
    let policy = Policy::default();
    let source = String::from(include_str!("cases/text_across_realms.js"));
    let program = run(compile(&Local, &source, CompileOptions::default(), &policy)).unwrap();
    drop(source);
    for policy in [policy, Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let ValueHandle::String(id) = run(realm.execute_value(&program)).unwrap() else {
            panic!()
        };
        realm
            .with_string(id, |units| {
                assert_eq!(units, [0xd83d, 0xde00, 0xd800, 0x131, 0x6f, 0x308]);
            })
            .unwrap();
    }
}

/// Accumulating 48 newly generated, distinct chunks fits the default fuel
/// limit and preserves each UTF-16 boundary and the saved intermediate value.
#[test]
fn accumulate_supplementary_chunks() {
    check(include_str!("cases/accumulate_supplementary_chunks.js"));
}

/// Indexed strings expose code units, while their iterators return each
/// encoded code point and remain exhausted on subsequent calls.
#[test]
fn iteration_and_indexing() {
    let source = include_str!("cases/iteration_and_indexing.js");
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Reject nullish receivers before observing any argument. Replacing
/// the error constructor or poisoning its prototype must have no effect.
#[test]
fn receiver_errors_precede_argument_effects() {
    check(include_str!(
        "cases/receiver_errors_precede_argument_effects.js"
    ));
}

/// Relative indices count code units after one numeric conversion per operand.
/// Substring and search positions still clamp negative offsets to zero.
#[test]
fn signed_string_indices() {
    check(include_str!("cases/signed_string_indices.js"));
}

/// A trusted string workload can exceed the default fuel quota. Restoring
/// just that quota makes exhaustion terminal even inside a guest catch.
#[test]
fn fuel_is_realm_local() {
    let trusted = Policy::permissive();
    let mut restricted = trusted.clone();
    restricted.set(Resource::Fuel, Policy::default().limit(Resource::Fuel));
    let source = include_str!("cases/fuel_is_realm_local.js");
    let program = run(compile(&Local, source, CompileOptions::default(), &trusted)).unwrap();
    let realm = Realm::new(&Local, &restricted);
    assert!(jillclimb_host::poll(realm.execute(&program)).is_pending());
    let realm = Realm::new(&Local, &trusted);
    assert_eq!(
        run(realm.execute(&program)).unwrap(),
        Value::Number(5_000_000.0)
    );
}

fn check(source: &str) {
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    for policy in [policy, Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// Constructing a String reads an inherited prototype getter after
/// conversion, with the original bound constructor as receiver.
#[test]
fn inherited_constructor_prototype() {
    check(include_str!("cases/inherited_constructor_prototype.js"));
}

/// Numeric results of conversion preserve hint order and the early pad
/// return. Explicit nullish results remain text after object conversion.
#[test]
fn inline_subjects_and_fillers() {
    check(include_str!("cases/inline_subjects_and_fillers.js"));
}

/// Defaults depend on the original argument. An object converting to
/// undefined supplies actual text, even when a later getter runs.
#[test]
fn converted_nullish_operands() {
    check(include_str!("cases/converted_nullish_operands.js"));
}

/// A predicate converts its subject before reading the pattern's match
/// property, then requests string and numeric hints in that order.
#[test]
fn ordered_coercions() {
    check(include_str!("cases/ordered_coercions.js"));
}

/// Pattern hooks receive the original subject and arguments. Their result
/// and thrown value propagate by identity without subject conversion.
#[test]
fn hooks_precede_coercion() {
    check(include_str!("cases/hooks_precede_coercion.js"));
}

/// An inherited proxy sees the original pattern. The flags conversion
/// precedes the hook lookup, and the hook receives the unconverted subject.
#[test]
fn intercepted_pattern_hook() {
    check(include_str!("cases/intercepted_pattern_hook.js"));
}

/// String predicates convert the subject before testing the pattern.
/// Hook lookup must enforce proxy invariants and propagate the first throw.
#[test]
fn intercepted_pattern_errors() {
    check(include_str!("cases/intercepted_pattern_errors.js"));
}

/// Search and match fall back to `RegExpCreate`. Creating the pattern
/// converts it to text without reading its source or testing `IsRegExp`.
#[test]
fn pattern_creation_reads_only_the_selected_hook() {
    check(include_str!(
        "cases/pattern_creation_reads_only_the_selected_hook.js"
    ));
}

/// Revocation during a prototype read permits an explicit object
/// result but prevents fallback to the constructor's intrinsic realm.
#[test]
fn constructor_revocation_during_prototype_read() {
    check(include_str!(
        "cases/constructor_revocation_during_prototype_read.js"
    ));
}

/// String.raw interleaves inherited reads with conversions. It never
/// tests indexed presence and cannot be redirected by replacing Reflect.
#[test]
fn intercepted_raw_literals() {
    check(include_str!("cases/intercepted_raw_literals.js"));
}

/// A locale list skips absent entries, sees data installed by a presence
/// trap and still validates later entries before selecting the first tag.
#[test]
fn intercepted_locale_order() {
    check(include_str!("cases/intercepted_locale_order.js"));
}

/// A failing match check takes priority over the matchAll getter.
#[test]
fn match_all_checks_match_first() {
    check(include_str!("cases/match_all_checks_match_first.js"));
}

/// Offsets count UTF-16 code units. The object returned by a replacement
/// callback is coerced exactly once and its dollar signs stay literal.
#[test]
fn replacer_coerces_result() {
    check(include_str!("cases/replacer_coerces_result.js"));
}

/// Nested string conversions advance on guest frames. A stricter frame
/// quota remains terminal inside a catch even with all other limits off.
#[test]
fn guest_conversion_depth() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let policy = Policy::permissive();
            let source = include_str!("cases/guest_conversion_depth.js");
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
            let mut strict = policy;
            strict.set(Resource::Frames, Limit::Finite(32));
            let realm = Realm::new(&Local, &strict);
            assert!(matches!(
                run(realm.execute(&program)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Code conversion stops at the first invalid argument. Concat permits a
/// null produced by guest conversion and preserves left-to-right effects.
#[test]
fn variadic_coercions() {
    check(include_str!("cases/variadic_coercions.js"));
}

/// Repeated getters on a primitive raw template share one wrapper. A
/// substitution can mutate a later literal and unused arguments stay inert.
#[test]
fn raw_wrapper_and_mutable_literals() {
    check(include_str!("cases/raw_wrapper_and_mutable_literals.js"));
}

/// Missing literals stringify as undefined. Missing substitutions,
/// unused arguments and empty raw lists contribute no text.
#[test]
fn raw_literals() {
    check(include_str!("cases/raw_literals.js"));
}

/// Nested calls preserve raw UTF-16 units and outer operands. A used
/// Symbol aborts before the next literal read and permits a fresh call.
#[test]
fn raw_nested_calls() {
    check(include_str!("cases/raw_nested_calls.js"));
}

/// Nested multi-match replacements and a throw on the second match keep
/// separate register windows and permit a fresh replacement after a catch.
#[test]
fn nested_replacement_windows() {
    check(include_str!("cases/nested_replacement_windows.js"));
}

/// Guest replacement of the integer prototype method cannot change how
/// primitive integers embedded in concatenation and callbacks are spelled.
#[test]
fn protected_integer_formatter() {
    check(include_str!("cases/protected_integer_formatter.js"));
}

/// A size returned by guest code cannot exceed the host's work-register
/// memory quota even when every other quota is disabled.
#[test]
fn raw_register_limit() {
    let mut policy = Policy::permissive();
    policy.set(Resource::MemoryBytes, Limit::Finite(8 * 1024 * 1024));
    let source = include_str!("cases/raw_register_limit.js");
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert!(jillclimb_host::poll(realm.execute(&program)).is_pending());
}

/// Casing reads the subject, length and present entries in order. The
/// first request alone selects the case rules, including CLDR aliases.
#[test]
fn locale_case_order() {
    check(include_str!("cases/locale_case_order.js"));
}

/// A branded locale supplies its canonical tag without user coercion.
/// Choosing its case rules still requires validating later requests.
#[test]
fn locale_case_uses_initialized_locale() {
    check(include_str!("cases/locale_case_uses_initialized_locale.js"));
}

/// Unchanged text still observes every locale effect. Expansions and
/// deletions can cancel in length without preserving the original string.
#[test]
fn unchanged_case_mapping() {
    check(include_str!("cases/unchanged_case_mapping.js"));
}

/// Every trailing locale must be valid. Abrupt completion propagates
/// immediately, and ordinary casing ignores locale arguments altogether.
#[test]
fn locale_case_failures() {
    check(include_str!("cases/locale_case_failures.js"));
}

/// `CreateHTML` converts the receiver before the attribute. It preserves lone
/// surrogates and escapes every double quote in the attribute alone.
#[test]
fn html_attribute_coercion() {
    check(include_str!("cases/html_attribute_coercion.js"));
}

/// Tag-only methods emit the prescribed tag and never observe an extra argument.
#[test]
fn html_ignores_unused_arguments() {
    check(include_str!("cases/html_ignores_unused_arguments.js"));
}

/// `substr` clamps indices in UTF-16 units and still converts a supplied
/// length when the start already lies past the end of the string.
#[test]
fn substr_clamps_after_ordered_conversions() {
    check(include_str!(
        "cases/substr_clamps_after_ordered_conversions.js"
    ));
}
