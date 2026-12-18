//! Observable Proxy descriptor checks through the public embedding API.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{CompileOptions, Policy, Realm, Value, compile};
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

/// Descriptor side effects precede missing-key errors. Diagnose fixed
/// keys before configurable keys, preserving UTF-16 and hiding symbols.
#[test]
fn own_key_diagnostics() {
    check(include_str!("cases/own_key_diagnostics.js"));
}

/// Reject a primitive target or handler without running guest conversion
/// hooks. `Proxy.revocable` checks the target before the handler too.
#[test]
fn invalid_proxy_arguments() {
    check(include_str!("cases/invalid_proxy_arguments.js"));
}

/// Get and define distinguish five target conflicts. Each creates a
/// fresh intrinsic error without disclosing the key or coercing a value.
#[test]
fn descriptor_conflicts() {
    check(include_str!("cases/descriptor_conflicts.js"));
}

/// Invalid trap results skip target reads. A descriptor getter cannot
/// change the facts captured before conversion, even on a nested Proxy.
#[test]
fn descriptor_effects() {
    check(include_str!("cases/descriptor_effects.js"));
}

/// Apply real trap effects before checking target restrictions. A
/// successful freeze, matching NaNs and missing optional fields are legal.
#[test]
fn genuine_restrictions() {
    check(include_str!("cases/genuine_restrictions.js"));
}

/// Revocation during descriptor conversion must look the same whether
/// or not the numeric key's spelling is already stored in the heap.
#[test]
fn revoked_definition() {
    check(include_str!("cases/revoked_definition.js"));
}
