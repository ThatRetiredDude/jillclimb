#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{CompileOptions, Policy, Realm, Value, ValueHandle, compile};
use jillclimb_host::{Local, run};

/// A closure keeps its exact function source after both input and program
/// are dropped. Multibyte scalars straddling a chunk boundary stay intact.
#[test]
fn retained_source() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let expected = format!(
        include_str!("cases/retained_source.js.in"),
        "a".repeat(1004)
    );
    let script = format!(
        include_str!("cases/retained_source_2.js.in"),
        expected = expected
    );
    let first = run(compile(&Local, &script, CompileOptions::default(), &policy)).unwrap();
    drop(script);
    run(realm.execute(&first)).unwrap();
    drop(first);
    let second = run(compile(
        &Local,
        include_str!("cases/retained_source.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let ValueHandle::String(id) = run(realm.execute_value(&second)).unwrap() else {
        panic!("expected string");
    };
    realm
        .with_string(id, |units| {
            assert!(units.iter().copied().eq(expected.encode_utf16()))
        })
        .unwrap();
}

/// Native function text uses the original name even after changing the
/// global binding.
#[test]
fn native_source() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let script = run(compile(
        &Local,
        include_str!("cases/native_source.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let ValueHandle::String(id) = run(realm.execute_value(&script)).unwrap() else {
        panic!("expected string");
    };
    realm
        .with_string(id, |units| {
            assert!(
                units
                    .iter()
                    .copied()
                    .eq("function Object() { [native code] }".encode_utf16())
            )
        })
        .unwrap();
}

/// A marker split across a fuel chunk boundary retains its meaning along
/// with real private-use scalars in the same function.
#[test]
fn retained_marker_boundary() {
    let policy = Policy::permissive();
    let realm = Realm::new(&Local, &policy);
    let script = run(compile(
        &Local,
        include_str!("cases/retained_marker_boundary.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    assert_eq!(run(realm.execute(&script)).unwrap(), Value::Boolean(true));
}

/// Ranges are byte offsets. Reject a truncated scalar at decode time and
/// never let a source view extend into another bytecode section.
#[test]
fn incomplete_span() {
    let policy = Policy::default();
    let source = include_str!("cases/incomplete_span.raw.js");
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    assert!(program.source_span(0..usize::MAX).is_none());
    assert!(program.source_span(1..4).unwrap().units().is_none());
    assert!(program.source_span(2..5).unwrap().units().is_none());
    assert!(
        program
            .source_span(1..5)
            .unwrap()
            .units()
            .unwrap()
            .eq("😀".encode_utf16())
    );
}

/// Two tables funded by the same budget can assign the same indices to
/// different bodies. Only the captured table may supply closure source.
#[test]
fn source_follows_the_closure_registry() {
    use jillclimb_bytecode::FunctionId;
    use jillclimb_call::BuiltinStep;
    use jillclimb_environment::EnvironmentId;
    use jillclimb_function_source::to_string;
    use jillclimb_functions::Closure;
    use jillclimb_policy::{Budget, Fault, Resource};
    use jillclimb_programs::Programs;

    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut heap = run(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    let mut retain = |text| {
        let image = run(compile(&Local, text, CompileOptions::default(), &policy)).unwrap();
        let mut programs = Programs::new();
        let code = run(programs.retain(&Local, &mut budget, &image)).unwrap();
        (programs, code)
    };
    let source = include_str!("cases/source_follows_the_closure_registry.raw.js");
    let (local, code) = retain(source);
    let (peer, other) = retain(include_str!(
        "cases/source_follows_the_closure_registry_2.raw.js"
    ));
    assert_eq!(code, other);
    local.link_heap(&budget, &mut heap).unwrap();
    let closure =
        Closure::capture(&local, &budget, code, FunctionId(0), EnvironmentId::GLOBAL).unwrap();
    let receiver =
        Value::Object(run(closure.create(&Local, &mut budget, &mut heap, None)).unwrap());
    let fuel = budget.used(Resource::Fuel);
    let live = budget.used(Resource::MemoryBytes);
    let result = run(to_string(&Local, &mut budget, &mut heap, &peer, receiver));
    assert!(matches!(result, Err(Fault::InvalidState)));
    assert_eq!(budget.used(Resource::Fuel), fuel);
    assert_eq!(budget.used(Resource::MemoryBytes), live);
    let step = run(to_string(&Local, &mut budget, &mut heap, &local, receiver)).unwrap();
    let BuiltinStep::Return(Value::String(id)) = step else {
        panic!("expected source");
    };
    assert!(
        heap.string(id)
            .unwrap()
            .iter()
            .copied()
            .eq(source.encode_utf16())
    );
}
