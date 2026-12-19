#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_bytecode::{FunctionId, FunctionKind, Instruction};
use jillclimb_host::{Local, run};

fn expect(source: &str) {
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy))
        .unwrap_or_else(|e| panic!("{source}: {e}"));
    for policy in [policy, Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let value = run(realm.execute(&program)).unwrap_or_else(|e| panic!("{source}: {e}"));
        assert_eq!(value, Value::Boolean(true), "{source}");
    }
}

/// A minimal one-field class fits the syntax-sized work stack and retains
/// a strict initializer in a separate region even without an expression.
#[test]
fn minimal_class() {
    for (source, kind) in [
        (
            include_str!("cases/minimal_class.js"),
            FunctionKind::DefaultBase,
        ),
        (
            include_str!("cases/minimal_class_2.js"),
            FunctionKind::DefaultBase,
        ),
        (
            include_str!("cases/minimal_class_3.js"),
            FunctionKind::DefaultBase,
        ),
        (
            include_str!("cases/minimal_class_4.js"),
            FunctionKind::DefaultBase,
        ),
        (
            include_str!("cases/minimal_class_5.js"),
            FunctionKind::Class,
        ),
    ] {
        let policy = Policy::default();
        let p = run(compile(&Local, source, CompileOptions::default(), &policy))
            .unwrap_or_else(|e| panic!("{source}: {e}"));
        let class = p.function(FunctionId(0)).unwrap();
        assert_eq!(class.kind, kind);
        assert!(matches!(
            p.instruction(class.entry),
            Some(Instruction::RunField { index: 0 })
        ));
        let initializer = p.function(FunctionId(1)).unwrap();
        assert_eq!(initializer.kind, FunctionKind::Initializer);
        assert!(initializer.strict);
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&p)).unwrap(), Value::Undefined);
    }
}

/// A base constructor runs each instance initializer before binding
/// parameters. Field closures capture neither parameters nor new.target.
#[test]
fn construction_order() {
    expect(include_str!("cases/construction_order.js"));
}

/// Keys run once at class definition. Static fields can construct instances
/// using all fields, including those following them in source order.
#[test]
fn computed_keys() {
    expect(include_str!("cases/computed_keys.js"));
    expect(include_str!("cases/computed_keys_2.js"));
}

/// Field definitions bypass inherited setters and do not collapse repeated
/// keys. A throw preserves earlier writes and skips constructor parameters.
#[test]
fn abrupt_instance() {
    expect(include_str!("cases/abrupt_instance.js"));
}

/// An uncreatable own field throws after the initializer's effects.
/// A replacement constructor result does not inherit the original fields.
#[test]
fn field_receiver() {
    expect(include_str!("cases/field_receiver.js"));
    expect(include_str!("cases/field_receiver_2.js"));
}

/// An initializer consumes a guest frame. A quota fault cannot enter a
/// guest catch, including in an otherwise unrestricted realm.
#[test]
fn initializer_frames() {
    let source = include_str!("cases/initializer_frames.js");
    let compiled = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Frames, Limit::Finite(2));
        let realm = Realm::new(&Local, &policy);
        assert!(matches!(
            run(realm.execute(&compiled)),
            Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
        ));
        policy.set(Resource::Frames, Limit::Finite(3));
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&compiled)).unwrap(), Value::Number(42.0));
    }
}

/// Recursive construction uses guest frames and preserves each suspended
/// field's receiver on a bounded native stack.
#[test]
fn nested_instances() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| expect(include_str!("cases/nested_instances.js")))
        .unwrap()
        .join()
        .unwrap();
}

/// Distinct evaluations of an anonymous class never share private brands.
/// Neither a string nor the same property on the prototype grants access.
#[test]
fn separate_private_brands() {
    expect(include_str!("cases/separate_private_brands.raw.js"));
}

/// Private static fields are absent until their initializer completes.
/// Inferred private names include the hash and exist before class static code.
#[test]
fn static_private_order() {
    expect(include_str!("cases/static_private_order.raw.js"));
}

/// A nested class can capture an outer brand, and a private declaration in
/// a nested class shadows that brand from the first computed key onward.
#[test]
fn nested_private_scopes() {
    expect(include_str!("cases/nested_private_scopes.js"));
}

/// A failed field initializer leaves only earlier private elements present.
/// Ordinary non-extensibility does not block the addition of private elements.
#[test]
fn partial_private_instance() {
    expect(include_str!("cases/partial_private_instance.js"));
}

/// Both inheritance links and the constructor backlink are installed before
/// methods and static fields run. Null heritage only removes the instance link.
#[test]
fn inheritance_links() {
    expect(include_str!("cases/inheritance_links.js"));
}

/// A constructor's prototype getter runs once before computed member names.
/// A non-constructor is rejected without observing its prototype.
#[test]
fn heritage_lookup() {
    expect(include_str!("cases/heritage_lookup.js"));
    expect(include_str!("cases/heritage_lookup_2.js"));
}

/// Heritage sees the outer private environment and the new class binding.
/// Closures created there retain both even when the class shadows a private name.
#[test]
fn heritage_private_scope() {
    expect(include_str!("cases/heritage_private_scope.js"));
}

/// Default forwarding and explicit super retain the original new.target.
/// Derived fields run after base initialization and before super returns.
#[test]
fn derived_initialization() {
    expect(include_str!("cases/derived_initialization.js"));
}

/// ECMA-262 §13.3.7.1 captures the superclass before evaluating arguments.
/// A change during a spread becomes visible on the next construction.
#[test]
fn capture_super_before_spread() {
    expect(include_str!("cases/capture_super_before_spread.js"));
}

/// The default derived constructor forwards its argument list directly.
/// An explicit rest and spread must observe the array iterator.
#[test]
fn default_forwarding_bypasses_iterator() {
    expect(include_str!(
        "cases/default_forwarding_bypasses_iterator.js"
    ));
}

/// A derived arrow captures an initially absent receiver and a live
/// new.target. Super initializes the receiver without retargeting either arrow.
#[test]
fn derived_lexical_receiver_and_target() {
    expect(include_str!("cases/derived_lexical_receiver_and_target.js"));
}

/// A derived constructor can return an object before binding this.
/// Missing super and primitive returns have distinct completion errors.
#[test]
fn derived_return() {
    expect(include_str!("cases/derived_return.js"));
}

/// A failed initializer leaves the derived receiver bound. Repeating super
/// still constructs the base, then fails before initializing more fields.
#[test]
fn derived_abrupt_field() {
    expect(include_str!("cases/derived_abrupt_field.js"));
}

/// Deep derived field initialization uses guest frames. Its frame limit
/// also terminates an evaluation protected by a guest catch block.
#[test]
fn nested_derived_instances() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = include_str!("cases/nested_derived_instances.js");
            let program = run(compile(
                &Local,
                source,
                CompileOptions::default(),
                &Policy::default(),
            ))
            .unwrap();
            for mut policy in [Policy::default(), Policy::permissive()] {
                let realm = Realm::new(&Local, &policy);
                assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
                policy.set(Resource::Frames, Limit::Finite(16));
                let limited = Realm::new(&Local, &policy);
                assert!(matches!(
                    run(limited.execute(&program)),
                    Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
                ));
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A derived constructor defers reading new.target.prototype until its base
/// is invoked, and an explicit object return can omit that access entirely.
#[test]
fn derived_construction_defers_prototype_lookup() {
    expect(include_str!(
        "cases/derived_construction_defers_prototype_lookup.js"
    ));
}

/// A static initializer and a closure created in a static block keep the
/// class as their home. Super reads use its most recent parent and receiver.
#[test]
fn static_super() {
    expect(include_str!("cases/static_super.js"));
    expect(include_str!("cases/static_super_2.js"));
}

/// Base methods install before fields and parameter evaluation. Instances
/// of one class share methods, while another evaluation has a distinct brand.
#[test]
fn installed_private_methods() {
    expect(include_str!("cases/installed_private_methods.js"));
}

/// Paired private accessors preserve effects and their receiver for updates.
/// A one-sided accessor throws on a request for the missing half.
#[test]
fn paired_private_accessors() {
    expect(include_str!("cases/paired_private_accessors.raw.js"));
}

/// Freezing ordinary properties leaves private elements independent.
/// A setter-only accessor still participates in a private brand check.
#[test]
fn frozen_private_receiver() {
    expect(include_str!("cases/frozen_private_receiver.js"));
}

/// A substituted receiver may be the class itself. Reinstalling its
/// brand fails after binding this and before running the fields again.
#[test]
fn substituted_private_receiver() {
    expect(include_str!("cases/substituted_private_receiver.js"));
}

/// Private methods use the same home rules as public methods. Computed
/// keys can capture a private identity whose static member installs later.
#[test]
fn private_method_homes() {
    expect(include_str!("cases/private_method_homes.js"));
}

/// A dynamic super write and a fresh object rest copy must fit on the
/// same small native stack as class construction.
#[test]
fn dynamic_class_on_small_stack() {
    const STACK_BYTES: usize = 64 * 1024;
    let source = include_str!("cases/dynamic_class_on_small_stack.js");
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    std::thread::Builder::new()
        .stack_size(STACK_BYTES)
        .spawn(move || {
            for policy in &[Policy::default(), Policy::permissive()] {
                let realm = Realm::new(&Local, policy);
                let result = run(std::pin::pin!(realm.execute(&code))).unwrap();
                assert_eq!(result, Value::Number(5.0));
            }
        })
        .unwrap()
        .join()
        .unwrap();
}
