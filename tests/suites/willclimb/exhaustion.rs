#![forbid(unsafe_code)]
#![cfg(test)]

use willclimb::{Limit, Policy, Resource};

/// Direct and indirect recursion must exhaust the frame budget, including
/// calls with large local storage. Check the same scripts after cache import.
#[test]
fn stack_exhaustion() {
    let mut policy = Policy::permissive();
    policy.set(Resource::Frames, Limit::Finite(1024));
    for (script, expected) in [
        ("call.wast", 2),
        ("call_indirect.wast", 2),
        ("fac.wast", 1),
        ("skip-stack-guard-page.wast", 10),
    ] {
        for cached in [false, true] {
            let checked = jillclimb_wasm::check_exhaustion(script, &policy, cached);
            assert_eq!(checked, expected, "{script}, cached={cached}");
        }
    }
}
