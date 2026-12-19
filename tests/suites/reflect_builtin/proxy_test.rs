//! Observable Proxy effects and invariants through the public interpreter.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::thread;

use jillclimb::{
    CompileOptions, ErrorKind, ExecutionError, Fault, Limit, Policy, Pristine, Realm, Resource,
    Value, compile,
};
use jillclimb_host::{Local, run};

fn check(scripts: &[&str], error: Option<ErrorKind>) {
    let policy = Policy::default();
    let template = run(Pristine::new(&Local, &policy)).unwrap();
    for strict in [false, true] {
        let options = CompileOptions {
            strict,
            ..CompileOptions::default()
        };
        for source in scripts {
            let realm = Realm::from_template(&Local, &policy, &template);
            let code = run(compile(&Local, source, options, &policy)).unwrap();
            match (error, run(realm.execute(&code))) {
                (None, Ok(value)) => assert_eq!(value, Value::Boolean(true), "{source}"),
                (Some(expected), Err(ExecutionError::Exception(thrown))) => {
                    assert_eq!(
                        realm.error_kind(thrown).unwrap(),
                        Some(expected),
                        "{source}"
                    );
                }
                (_, other) => panic!("{source} produced {other:?}"),
            }
        }
    }
}

/// Inherited traps receive the original receiver. Forwarding uses the
/// retained internal methods even if the guest replaces a Reflect property.
#[test]
fn receivers_and_forwarding() {
    check(
        &[
            include_str!("proxy_cases/receivers_and_forwarding.js"),
            include_str!("proxy_cases/receivers_and_forwarding_2.js"),
            include_str!("proxy_cases/receivers_and_forwarding_3.js"),
            include_str!("proxy_cases/receivers_and_forwarding_4.js"),
            include_str!("proxy_cases/receivers_and_forwarding_5.js"),
            include_str!("proxy_cases/receivers_and_forwarding_6.js"),
            include_str!("proxy_cases/receivers_and_forwarding_7.js"),
            include_str!("proxy_cases/receivers_and_forwarding_8.js"),
        ],
        None,
    );
}

/// Target metadata is captured after the trap but before converting its
/// report. `HasProperty` and `Get` each start from the original descriptor.
#[test]
fn descriptor_observation_order() {
    check(
        &[
            include_str!("proxy_cases/descriptor_observation_order.js"),
            include_str!("proxy_cases/descriptor_observation_order_2.js"),
            include_str!("proxy_cases/descriptor_observation_order_3.js"),
            include_str!("proxy_cases/descriptor_observation_order_4.js"),
            include_str!("proxy_cases/descriptor_observation_order_5.js"),
            include_str!("proxy_cases/descriptor_observation_order_6.js"),
            include_str!("proxy_cases/descriptor_observation_order_7.js"),
            include_str!("proxy_cases/descriptor_observation_order_8.js"),
        ],
        None,
    );
}

/// Proxy ownKeys reads the complete typed list before rejecting duplicates.
/// The original order, including symbols, survives exact-set validation.
#[test]
fn key_list_effects() {
    check(
        &[
            include_str!("proxy_cases/key_list_effects.js"),
            include_str!("proxy_cases/key_list_effects_2.js"),
            include_str!("proxy_cases/key_list_effects_3.js"),
            include_str!("proxy_cases/key_list_effects_4.js"),
            include_str!("proxy_cases/key_list_effects_5.js"),
        ],
        None,
    );
}

/// A successful trap cannot hide or misrepresent non-configurable state,
/// pretend to close an open target or change its completed request.
#[test]
fn rejected_traps() {
    check(
        &[
            include_str!("proxy_cases/rejected_traps.js"),
            include_str!("proxy_cases/rejected_traps_2.js"),
            include_str!("proxy_cases/rejected_traps_3.js"),
            include_str!("proxy_cases/rejected_traps_4.js"),
            include_str!("proxy_cases/rejected_traps_5.js"),
            include_str!("proxy_cases/rejected_traps_6.js"),
            include_str!("proxy_cases/rejected_traps_7.js"),
            include_str!("proxy_cases/rejected_traps_8.js"),
            include_str!("proxy_cases/rejected_traps_9.js"),
            include_str!("proxy_cases/rejected_traps_10.js"),
            include_str!("proxy_cases/rejected_traps_11.js"),
            include_str!("proxy_cases/rejected_traps_12.js"),
            include_str!("proxy_cases/rejected_traps_13.js"),
            include_str!("proxy_cases/rejected_traps_14.js"),
            include_str!("proxy_cases/rejected_traps_15.js"),
            include_str!("proxy_cases/rejected_traps_16.js"),
        ],
        Some(ErrorKind::Type),
    );
}

/// Deep forwarding is iterative. A frame quota terminates outside guest
/// exception handling even when a missing trap forwards repeatedly.
#[test]
fn bounded_stack() {
    thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(|| {
            let source = include_str!("proxy_cases/bounded_stack.js");
            let mut policy = Policy::default();
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(1.0));
            policy.set(Resource::Frames, Limit::Finite(8));
            let limited = Realm::new(&Local, &policy);
            assert!(matches!(
                run(limited.execute(&program)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A computed numeric key escapes as a string through an inherited proxy
/// even when no guest property has ever used that spelling.
#[test]
fn observed_primitive_names() {
    check(
        &[
            include_str!("proxy_cases/observed_primitive_names.js"),
            include_str!("proxy_cases/observed_primitive_names_2.js"),
            include_str!("proxy_cases/observed_primitive_names_3.js"),
        ],
        None,
    );
}

/// Key coercion precedes the attribute getters. The final definition
/// sees a property added or a proxy revoked by those getters.
#[test]
fn changed_during_definition() {
    check(
        &[
            include_str!("proxy_cases/changed_during_definition.js"),
            include_str!("proxy_cases/changed_during_definition_2.js"),
        ],
        None,
    );
}

/// An inherited write can ignore an invalid index, reject a definition or
/// throw during conversion. Proxy forwarding preserves each outcome.
#[test]
fn inherited_write_outcomes() {
    check(
        &[
            include_str!("proxy_cases/inherited_write_outcomes.js"),
            include_str!("proxy_cases/inherited_write_outcomes_2.js"),
            include_str!("proxy_cases/inherited_write_outcomes_3.js"),
        ],
        None,
    );
}

/// A nested Proxy reads the descriptor after the trap. Errors are fresh,
/// use the realm intrinsic and reveal neither the key nor the rejected value.
#[test]
fn property_trap_diagnostics() {
    check(
        &[include_str!("proxy_cases/property_trap_diagnostics.js")],
        None,
    );
}

/// Prototype lookup runs only after a successful extensibility check.
/// Nested abrupt completions take precedence over outer Proxy errors.
#[test]
fn prototype_trap_diagnostics() {
    check(
        &[include_str!("proxy_cases/prototype_trap_diagnostics.js")],
        None,
    );
}

/// A non-extensible target cannot hide an own property. Once the trap
/// really deletes it, an inherited property imposes no such restriction.
#[test]
fn successful_delete_and_hidden_own_property() {
    check(
        &[include_str!(
            "proxy_cases/successful_delete_and_hidden_own_property.js"
        )],
        None,
    );
}

/// Fixed, missing and unexpected symbol keys must not disclose descriptions.
#[test]
fn symbol_key_mismatches() {
    check(
        &[include_str!("proxy_cases/symbol_key_mismatches.js")],
        None,
    );
}
