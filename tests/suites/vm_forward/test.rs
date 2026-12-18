#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{CompileOptions, Fault, Limit, Policy, Realm, Resource, Value, compile};
use jillclimb_host::{Local, run};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_policy::Budget;
use jillclimb_programs::Programs;

/// Constructor checks follow private targets. Snapshot readers can cancel
/// every hop independently of evaluation fuel, including the final target.
#[test]
fn constructor_work() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = run(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    let programs = Programs::<Local>::new();
    for (target, expected) in [
        (Intrinsic::Object, true),
        (Intrinsic::FunctionPrototype, false),
    ] {
        let mut id = heap.intrinsic(target).unwrap();
        run(heap.reserve(&Local, &mut budget, 2000, 0)).unwrap();
        for _ in 0..1000 {
            id = heap
                .create_bound_function(&Local, &mut budget, id, None, Value::Undefined, &[])
                .unwrap();
        }
        assert_eq!(
            jillclimb_constructors::is_constructor(&Local, &mut budget, &heap, &programs, id)
                .unwrap(),
            expected
        );
        let mut remaining = 1000_u32;
        let result = jillclimb_constructors::is_constructor_with(&heap, &programs, id, || {
            remaining = remaining.checked_sub(1).ok_or(Fault::Cancelled)?;
            Ok(())
        });
        assert!(matches!(result, Err(Fault::Cancelled)));
        assert_eq!(remaining, 0);
    }
}

fn check(source: &str, expected: Value) {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|error| panic!("cannot compile {source}: {error}"));
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let value = run(realm.execute(&program))
            .unwrap_or_else(|error| panic!("cannot execute {source}: {error}"));
        assert!(expected.same_value(value), "{value:?}");
    }
}

/// A getter for length and its numeric coercion precede indexed getters.
/// Each subsequent lookup observes mutations made by earlier callbacks.
#[test]
fn getter_order() {
    check(
        include_str!("cases/getter_order.js"),
        Value::Number(12374.0),
    );
}

/// Chained calls can forward a staged register window and then drop its
/// leading argument. Empty lists retain the strict receiver.
#[test]
fn nested_call() {
    check(include_str!("cases/nested_call.js"), Value::Number(12.0));
    check(include_str!("cases/nested_call_2.js"), Value::Number(-0.0));
}

/// An indexed throw stops collection before the next getter and the call.
/// Both that throw and a throw by the final callee retain their identity.
#[test]
fn abrupt_completion() {
    check(
        include_str!("cases/abrupt_completion.js"),
        Value::Number(12.0),
    );
}

/// A huge guest-supplied length exhausts fuel or memory before storage
/// is requested. Guest code cannot catch either terminal fault.
#[test]
fn hostile_length() {
    let program = run(compile(
        &Local,
        include_str!("cases/hostile_length.js"),
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    let mut trusted = Policy::permissive();
    trusted.set(Resource::MemoryBytes, Limit::Finite(16 * 1024 * 1024));
    for policy in [Policy::default(), trusted] {
        let realm = Realm::new(&Local, &policy);
        assert!(jillclimb_host::poll(realm.execute(&program)).is_pending());
    }
}

/// Guest recursion through apply uses metered guest frames even when the
/// host executes the program on a 128 KiB native stack.
#[test]
fn deep_apply() {
    let source = include_str!("cases/deep_apply.js");
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || {
            let mut policy = Policy::permissive();
            policy.set(Resource::Frames, Limit::Finite(1538));
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(512.0));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// The innermost bound receiver wins. Every prefix precedes its caller's
/// arguments. Object identities and the original length and name survive.
#[test]
fn bound_call() {
    check(include_str!("cases/bound_call.js"), Value::Number(123.0));
}

/// Construction retargets new.target at every matching bound wrapper.
/// An explicit unrelated new.target and its prototype are retained.
#[test]
fn bound_construction() {
    check(
        include_str!("cases/bound_construction.js"),
        Value::Number(369.0),
    );
}

/// Binding captures the prototype before the length and name getters.
/// A length getter can change the target without changing the new wrapper.
#[test]
fn bound_metadata() {
    check(
        include_str!("cases/bound_metadata.js"),
        Value::Number(125.0),
    );
}

/// A Proxy may run another bind while reporting its length descriptor.
/// Resumption keeps the outer target and skips Get if the descriptor is absent.
#[test]
fn bind_during_structure_query() {
    check(
        include_str!("cases/bind_during_structure_query.js"),
        Value::Boolean(true),
    );
}

/// Ordinary instance checks on a bound function delegate even primitive
/// operands to the target's custom handler after resolving its getter.
#[test]
fn bound_instance_method() {
    check(
        include_str!("cases/bound_instance_method.js"),
        Value::Number(13.0),
    );
}

/// Hundreds of nested bindings use just one forwarding frame and one
/// target frame in addition to the script. The first receiver still wins.
#[test]
fn deep_bound_chain() {
    let source = include_str!("cases/deep_bound_chain.js");
    let mut policy = Policy::default();
    policy.set(Resource::Frames, Limit::Finite(3));
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(7.0));
}

/// The argument list is read before new.target.prototype. Replacing that
/// property in the getter cannot change the prototype of this instance.
#[test]
fn construct_reads_prototype_once() {
    check(
        include_str!("cases/construct_reads_prototype_once.js"),
        Value::Number(12345.0),
    );
}

/// An inherited getter can construct a second instance, throw the same
/// object to the caller, or return a primitive to select the realm default.
#[test]
fn construct_getter_completion() {
    check(
        include_str!("cases/construct_getter_completion.js"),
        Value::Number(1234.0),
    );
}

/// A revoked new target can supply an object prototype from its active
/// trap. Only a primitive result requires consulting the target's realm.
#[test]
fn revoked_new_target() {
    check(
        include_str!("cases/revoked_new_target.js"),
        Value::Boolean(true),
    );
}

/// Spread captures the callee before the arguments, caches next once,
/// preserves the receiver and stops reading values when done is true.
#[test]
fn spread_order() {
    check(
        include_str!("cases/spread_order.js"),
        Value::Number(12_345_657.0),
    );
}

/// Nested spread calls retain separate lists. Construction, forwarding
/// and empty spreads preserve new.target and the arguments' identities.
#[test]
fn spread_invocations() {
    check(
        include_str!("cases/spread_invocations.js"),
        Value::Number(4321.0),
    );
    check(
        include_str!("cases/spread_invocations_2.js"),
        Value::Boolean(true),
    );
    check(
        include_str!("cases/spread_invocations_3.js"),
        Value::Undefined,
    );
}

/// Nullish optional calls skip iteration. Invalid callees still evaluate
/// arguments, and iterator failure precedes a non-callable error.
#[test]
fn spread_abrupt() {
    check(include_str!("cases/spread_abrupt.js"), Value::Number(3.0));
}

/// Repeated staging, invocation and unwinding stay on the metered guest
/// stack even when hundreds of spread calls are live at once.
#[test]
fn deep_spread() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            check(include_str!("cases/deep_spread.js"), Value::Number(320.0));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Abrupt iterator steps propagate before later arguments or the call.
/// Spread never looks up the iterator's return method on these paths.
#[test]
fn spread_step_errors() {
    for step in [
        include_str!("cases/spread_step_errors.js"),
        include_str!("cases/spread_step_errors_2.js"),
        include_str!("cases/spread_step_errors_3.js"),
    ] {
        let source = format!(include_str!("cases/spread_step_errors.js.in"), step = step);
        check(&source, Value::Boolean(true));
    }
}

/// Reentrant prototype lookups preserve the original call arguments
/// and destination across many guest constructors on a small native stack.
#[test]
fn deep_prototype_getter() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            check(
                include_str!("cases/deep_prototype_getter.js"),
                Value::Boolean(true),
            );
        })
        .unwrap()
        .join()
        .unwrap();
}
