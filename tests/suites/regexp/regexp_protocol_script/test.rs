//! Observable regular expression hooks through the public interpreter.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_host::{Local, run};

fn check(source: &str) {
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
    }
}

/// Annex B.2.4.1 requires the matcher slot regardless of the constructor.
/// A Proxy has no such slot and must fail before converting the pattern.
#[test]
fn recompile_checks_internal_slot() {
    check(include_str!("cases/recompile_checks_internal_slot.js"));
}

/// Search restores -0 after custom exec but before reading a raw
/// object-valued position. An abrupt exec bypasses the restoration.
#[test]
fn search_effects() {
    check(include_str!("cases/search_effects.js"));
}

/// String.prototype.matchAll forwards the failed clone's diagnostic even
/// for a named escape that was a literal in the original matcher.
#[test]
fn string_match_all_clone_syntax_error() {
    check(include_str!("cases/string_match_all_clone_syntax_error.js"));
}

/// Nested matchAll copies a changed index after subject conversion. The
/// outer search resumes conversion only once, even when valueOf throws.
#[test]
fn nested_subject_conversion() {
    check(include_str!("cases/nested_subject_conversion.js"));
}

/// Changing flags and exec from an empty result getter preserves the
/// originally observed v advancement and takes the new exec on the next pass.
#[test]
fn live_global_matches() {
    check(include_str!("cases/live_global_matches.js"));
}

/// A bound species changes the source index before the iterator copies
/// it. Finishing an inner step never revives the iterator on outer return.
#[test]
fn reentrant_iterator() {
    check(include_str!("cases/reentrant_iterator.js"));
}

/// Each nested guest call keeps its own converted prefix. Frame
/// exhaustion remains terminal with every other optional limit disabled.
#[test]
fn nested_match_stack() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = include_str!("cases/nested_match_stack.js");
            let mut policy = Policy::permissive();
            let code = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            assert_eq!(
                run(Realm::new(&Local, &policy).execute(&code)).unwrap(),
                Value::Boolean(true)
            );
            policy.set(Resource::Frames, Limit::Finite(15));
            assert!(matches!(
                run(Realm::new(&Local, &policy).execute(&code)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// An override can return an object whose "0" getter must never run for a
/// non-global matcher. A symbol in a flags conversion must stop before exec.
#[test]
fn non_global_result() {
    check(include_str!("cases/non_global_result.js"));
}

/// Inherited traps see the original receiver. Search restores the
/// position before reading a proxied result even if Reflect is shadowed.
#[test]
fn intercepted_search() {
    check(include_str!("cases/intercepted_search.js"));
}

/// Interrupted replacement and a lazy iterator retain the original
/// pattern even when the receiver is recompiled by the first callback.
#[test]
fn original_pattern_survives_recompilation() {
    check(include_str!(
        "cases/original_pattern_survives_recompilation.js"
    ));
}

/// Proxied species selection precedes flags. Iterator publication waits
/// for a successful lastIndex assignment and never repeats the write.
#[test]
fn intercepted_iteration() {
    check(include_str!("cases/intercepted_iteration.js"));
}

/// A branded matcher must classify a proxied constructor before reading
/// flags, including after revocation.
#[test]
fn proxy_constructor_selection() {
    check(include_str!("cases/proxy_constructor_selection.js"));
}

/// A zero-width match updates legacy history even without a split.
/// On nonempty input the splitter never tries the terminal position.
#[test]
fn last_split_attempt() {
    check(include_str!("cases/last_split_attempt.js"));
}

/// Rejected exec writes precede match history. A rejected iterator
/// advance after non-global exec must preserve that successful match.
#[test]
fn readonly_iterator_advance() {
    check(include_str!("cases/readonly_iterator_advance.js"));
}

/// A failing lastIndex write precedes the legacy history update.
/// Earlier successful matches, including one from coercion, stay visible.
#[test]
fn rejected_index_write_keeps_history() {
    check(include_str!("cases/rejected_index_write_keeps_history.js"));
}
