#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{
    Capability, CompileError, CompileOptions, ExecutionError, Fault, Goal, Policy, Realm, Value,
    compile,
};
use jillclimb_bytecode::{Condition, Declaration, Instruction, Target};
use jillclimb_host::{Local, run};

fn instructions(source: &str) -> Vec<Instruction> {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|err| panic!("{source}: {err}"));
    (0..program.layout().instructions)
        .map(|index| program.instruction(Target(index)).unwrap())
        .collect()
}

fn execute(source: &str) -> Value {
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy))
        .unwrap_or_else(|error| panic!("{source}: {error}"));
    run(Realm::new(&Local, &policy).execute(&program))
        .unwrap_or_else(|error| panic!("{source}: {error}"))
}

/// The temporary lexical scope precedes iterator acquisition. Step and
/// value retrieval precede the region which closes on a binding/body throw.
#[test]
fn iterator_regions() {
    let code = instructions(include_str!("iteration_cases/iterator_regions.js"));
    let mut handlers = Vec::new();
    let mut calls = Vec::new();
    let mut checks = Vec::new();
    let mut declarations = Vec::new();
    for (at, op) in code.iter().enumerate() {
        if let Instruction::Handler { target, scopes, .. } = op {
            assert_eq!(*scopes, 0);
            handlers.push((at, usize::try_from(target.0).unwrap()));
        }
        if matches!(op, Instruction::Call { .. }) {
            calls.push(at);
        }
        if matches!(op, Instruction::RequireObject { .. }) {
            checks.push(at);
        }
        if let Instruction::Declare { kind, .. } = op {
            declarations.push((at, *kind));
        }
    }
    assert_eq!(declarations.len(), 2);
    assert_eq!(declarations[0].1, Declaration::Let);
    assert_eq!(declarations[1].1, Declaration::Const);
    assert_eq!(handlers.len(), 2);
    assert_eq!(calls.len(), 4);
    assert_eq!(checks, [calls[0] + 1, calls[1] + 1, calls[3] + 1]);
    assert!(declarations[0].0 < calls[0] && calls[1] < handlers[0].0);
    assert!(handlers[0].0 < declarations[1].0 && declarations[1].0 < handlers[0].1);
    assert_eq!(handlers[0].1, handlers[1].0);
    assert!(handlers[1].0 < calls[2] && calls[2] < handlers[1].1);
    assert!(matches!(code[handlers[1].1], Instruction::Throw { .. }));
    assert!(handlers[1].1 < calls[3]);
    assert!(code.iter().any(|op| matches!(
        op,
        Instruction::Branch {
            when: Condition::NotNullish,
            ..
        }
    )));
}

/// Async iteration falls back only when the method is nullish. It awaits
/// each step and close, including the close preceding a pending throw.
#[test]
fn asynchronous_regions() {
    let code = instructions(include_str!("iteration_cases/asynchronous_regions.js"));
    let mut calls = Vec::new();
    let mut awaits = Vec::new();
    let mut handlers = Vec::new();
    let mut wraps = Vec::new();
    for (at, &op) in code.iter().enumerate() {
        match op {
            Instruction::Call { .. } => calls.push(at),
            Instruction::Await { .. } => awaits.push(at),
            Instruction::Handler { target, .. } => {
                handlers.push((at, usize::try_from(target.0).unwrap()));
            }
            Instruction::AsyncFromSync { .. } => wraps.push(at),
            _ => {}
        }
    }
    assert_eq!(calls.len(), 5);
    assert_eq!(awaits, [calls[2] + 1, calls[3] + 1, calls[4] + 1]);
    assert_eq!(wraps.len(), 1);
    assert!(calls[1] < wraps[0] && wraps[0] < calls[2]);
    let key = code
        .iter()
        .position(|op| matches!(op, Instruction::AsyncIteratorKey { .. }))
        .unwrap();
    assert!(matches!(code[key + 1], Instruction::GetProperty { .. }));
    let Instruction::Branch {
        when: Condition::Nullish,
        target,
        ..
    } = code[key + 2]
    else {
        panic!("missing synchronous fallback")
    };
    assert!(matches!(
        code[usize::try_from(target.0).unwrap()],
        Instruction::IteratorKey { .. }
    ));
    for result in [calls[0], calls[1], awaits[0], awaits[2]] {
        assert!(matches!(
            code[result + 1],
            Instruction::RequireObject { .. }
        ));
    }
    assert_eq!(handlers.len(), 2);
    assert!(awaits[0] < handlers[0].0);
    assert_eq!(handlers[0].1, handlers[1].0);
    assert!(handlers[1].0 < calls[3] && awaits[1] < handlers[1].1);
    assert!(matches!(code[handlers[1].1], Instruction::Throw { .. }));
}

/// Top-level for-await-of requires a module and uses the same suspension
/// protocol as an asynchronous function.
#[test]
fn top_level_async_iteration() {
    let source = include_str!("iteration_cases/top_level_async_iteration.js");
    let policy = Policy::default();
    let options = CompileOptions::default();
    assert!(matches!(
        run(compile(&Local, source, options, &policy)),
        Err(CompileError::Syntax { .. })
    ));
    let module = CompileOptions {
        goal: Goal::Module,
        ..options
    };
    let program = run(compile(&Local, source, module, &policy)).unwrap();
    let mut awaits = 0;
    for i in 0..program.layout().instructions {
        if matches!(
            program.instruction(Target(i)),
            Some(Instruction::Await { .. })
        ) {
            awaits += 1;
        }
    }
    assert_eq!(awaits, 3);
}

/// The sloppy Annex B initializer runs before enumerating. For-in has
/// no iterator return method and skips nullish sources without touching LHS.
#[test]
fn enumeration() {
    let code = instructions(include_str!("iteration_cases/enumeration.js"));
    let at = |predicate: fn(&Instruction) -> bool| code.iter().position(predicate).unwrap();
    assert!(
        at(|op| matches!(op, Instruction::PutResolved { .. }))
            < at(|op| matches!(op, Instruction::LoadName { .. }))
    );
    assert!(
        at(|op| matches!(op, Instruction::ForInStart { .. }))
            < at(|op| matches!(op, Instruction::ForInNext { .. }))
    );
    assert!(
        !code
            .iter()
            .any(|op| matches!(op, Instruction::Call { .. } | Instruction::Handler { .. }))
    );
    assert_eq!(
        execute(include_str!("iteration_cases/enumeration_2.js")),
        Value::Undefined
    );
}

/// The assignment target of a for-of loop is evaluated and written inside
/// the region protected by iterator cleanup.
#[test]
fn repeated_property_reference() {
    let code = instructions(include_str!(
        "iteration_cases/repeated_property_reference.js"
    ));
    let start = code
        .iter()
        .position(|op| matches!(op, Instruction::Handler { .. }))
        .unwrap();
    let Instruction::Handler { target, .. } = code[start] else {
        panic!("handler")
    };
    let body = &code[start..usize::try_from(target.0).unwrap()];
    assert!(
        body.iter()
            .any(|op| matches!(op, Instruction::SetProperty { .. }))
    );
}

/// Exit paths share a close sequence, even across try/finally, an inner
/// enumeration, and returns from a separately compiled function.
#[test]
fn nested_transfers() {
    let code = instructions(include_str!("iteration_cases/nested_transfers.js"));
    assert_eq!(
        code.iter()
            .filter(|op| matches!(op, Instruction::Call { .. }))
            .count(),
        4
    );
    assert_eq!(
        code.iter()
            .filter(|op| matches!(op, Instruction::Handler { .. }))
            .count(),
        3
    );
}

/// Destructured names are uninitialized while evaluating the input.
/// Nullish enumeration skips the assignment target but still runs Annex B
/// initializers before testing the source.
#[test]
fn binding_head_effects() {
    for (source, expected) in [
        (include_str!("iteration_cases/binding_head_effects.js"), 3.0),
        (
            include_str!("iteration_cases/binding_head_effects_2.js"),
            2.0,
        ),
        (
            include_str!("iteration_cases/binding_head_effects_3.js"),
            1.0,
        ),
        (
            include_str!("iteration_cases/binding_head_effects_4.js"),
            4.0,
        ),
    ] {
        assert_eq!(execute(source), Value::Number(expected), "{source}");
    }
}

/// Each iteration disposes its captured resource before the next step
/// or iterator close. Exhaustion and a local continue do not call return.
#[test]
fn iteration_resources() {
    let setup = include_str!("iteration_cases/iteration_resources.js");
    for (body, expected) in [
        (
            include_str!("iteration_cases/iteration_resources_2.js"),
            12123.0,
        ),
        (
            include_str!("iteration_cases/iteration_resources_3.js"),
            12.0,
        ),
        (
            include_str!("iteration_cases/iteration_resources_4.js"),
            1234.0,
        ),
        (
            include_str!("iteration_cases/iteration_resources_5.js"),
            23.0,
        ),
        (
            include_str!("iteration_cases/iteration_resources_6.js"),
            2.0,
        ),
        (
            include_str!("iteration_cases/iteration_resources_7.js"),
            1.0,
        ),
        (
            include_str!("iteration_cases/iteration_resources_8.js"),
            3.0,
        ),
        (
            include_str!("iteration_cases/iteration_resources_9.js"),
            2367.0,
        ),
        (
            include_str!("iteration_cases/iteration_resources_10.js"),
            34.0,
        ),
    ] {
        let source = format!(
            include_str!("iteration_cases/iteration_resources.js.in"),
            setup = setup,
            body = body
        );
        assert_eq!(execute(&source), Value::Number(expected), "{body}");
    }
}

/// A short loop has as few as seven syntax nodes. Its initialized value
/// is captured without an extra pending compilation step per loop.
#[test]
fn minimal_resource_loops() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let eval = |source: &str| {
        let code = run(compile(&Local, source, CompileOptions::default(), &policy))
            .unwrap_or_else(|error| panic!("{source}: {error}"));
        run(realm.execute(&code)).unwrap()
    };
    eval(include_str!(
        "iteration_cases/minimal_resource_loops.raw.js"
    ));
    for body in [
        include_str!("iteration_cases/minimal_resource_loops_2.raw.js"),
        include_str!("iteration_cases/minimal_resource_loops_3.raw.js"),
        include_str!("iteration_cases/minimal_resource_loops_4.raw.js"),
        include_str!("iteration_cases/minimal_resource_loops_5.raw.js"),
    ] {
        eval(&format!(
            include_str!("iteration_cases/minimal_resource_loops.js.in"),
            body = body
        ));
    }
    assert_eq!(
        eval(include_str!(
            "iteration_cases/minimal_resource_loops_6.raw.js"
        )),
        Value::Number(4.0)
    );
}

/// A native guest iterator supplies each lexical pattern with its own value.
#[test]
fn segment_iterator() {
    let source = include_str!("iteration_cases/segment_iterator.js");
    assert_eq!(execute(source), Value::Number(127.0));
}

/// A guest return method runs once per exited iterator, after inner
/// finalizers. A pending function return keeps its original value.
#[test]
fn guest_return_order() {
    let script = include_str!("iteration_cases/guest_return_order.js");
    assert_eq!(execute(script), Value::Number(1233.0));
}

/// Capturing the lexical value in a closure retains one mutable binding
/// per iteration. Mutating one does not affect the others or the RHS scope.
#[test]
fn lexical_iteration_captures() {
    let script = include_str!("iteration_cases/lexical_iteration_captures.js");
    assert_eq!(execute(script), Value::Number(33.0));
}

/// A failing close replaces a break but preserves a prior guest throw.
/// A failing step never calls the close method.
#[test]
fn guest_throw_precedence() {
    let script = include_str!("iteration_cases/guest_throw_precedence.js");
    assert_eq!(execute(script), Value::Number(1232.0));
}

/// The iterator's next method doubles as an observable return method.
/// Breaking must advance it exactly once. Continuing locally must not.
#[test]
fn closing_effects() {
    let setup = include_str!("iteration_cases/closing_effects.js");
    for (source, expected) in [
        (include_str!("iteration_cases/closing_effects_2.js"), 2.0),
        (include_str!("iteration_cases/closing_effects_3.js"), 3.0),
        (include_str!("iteration_cases/closing_effects_4.js"), 4.0),
        (include_str!("iteration_cases/closing_effects_5.js"), 1.0),
        (include_str!("iteration_cases/closing_effects_6.js"), 73.0),
        (include_str!("iteration_cases/closing_effects_7.js"), 2.0),
        (include_str!("iteration_cases/closing_effects_8.js"), 0.0),
        (include_str!("iteration_cases/closing_effects_9.js"), 4.0),
    ] {
        let source = format!(
            include_str!("iteration_cases/closing_effects.js.in"),
            setup = setup,
            source = source
        );
        assert_eq!(execute(&source), Value::Number(expected), "{source}");
    }
}

/// Simultaneously active enumerators use distinct private slots. Later
/// loops and independent function bodies can reuse the first slot.
#[test]
fn private_enumerators() {
    let source = include_str!("iteration_cases/private_enumerators.js");
    let mut starts = Vec::new();
    let mut steps = Vec::new();
    let mut references = Vec::new();
    for instruction in instructions(source) {
        if let Instruction::PutResolved { reference, .. } = instruction {
            references.push(reference.0);
        }
        if let Instruction::ForInStart { dst, .. } = instruction {
            starts.push(dst.0);
        }
        if let Instruction::ForInNext { enumerator, .. } = instruction {
            steps.push(enumerator.0);
        }
    }
    assert_eq!(starts, [0, 1, 0, 0]);
    assert_eq!(steps, starts);
    assert_eq!(references, [1, 2, 1, 1]);
    let program = run(compile(
        &Local,
        include_str!("iteration_cases/private_enumerators_2.js"),
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    // One completion, one value, two enumerators and one name/base pair.
    assert_eq!(program.layout().registers, 6);
}

/// Enumeration orders index keys before other names, falls back to
/// prototypes, and boxes strings using UTF-16 indices.
#[test]
fn enumerable_keys() {
    for (source, expected) in [
        (include_str!("iteration_cases/enumerable_keys.js"), 123.0),
        (include_str!("iteration_cases/enumerable_keys_2.js"), 342.0),
        (include_str!("iteration_cases/enumerable_keys_3.js"), 3.0),
        (include_str!("iteration_cases/enumerable_keys_4.js"), 4.0),
    ] {
        assert_eq!(execute(source), Value::Number(expected), "{source}");
    }
}

/// Independent cursors survive nested loops and calls with different
/// frame widths. Continuing an outer enumeration skips the inner tail.
#[test]
fn nested_enumeration() {
    let source = include_str!("iteration_cases/nested_enumeration.js");
    assert_eq!(execute(source), Value::Number(11.0));
}

/// A loop evaluates a web-compatible target only for a retrieved value.
/// `ReferenceError` replaces a guest throw there and bypasses `IteratorClose`.
#[test]
fn call_target() {
    for source in [
        include_str!("iteration_cases/call_target.raw.js"),
        include_str!("iteration_cases/call_target_2.raw.js"),
        include_str!("iteration_cases/call_target_3.raw.js"),
        include_str!("iteration_cases/call_target_4.raw.js"),
    ] {
        assert_eq!(execute(source), Value::Boolean(true), "{source}");
    }
}

/// A return injected into a suspended loop target is also replaced.
/// An enclosing finalizer still runs and the loop iterator is not closed.
#[test]
fn suspended_call_target() {
    for kind in ["in", "of"] {
        let source = format!(
            include_str!("iteration_cases/suspended_call_target.js.in"),
            kind = kind
        );
        assert_eq!(execute(&source), Value::Boolean(true), "{source}");
    }
}

/// A loop's synthetic handler cannot intercept a denied host request.
#[test]
fn call_target_denial() {
    let program = run(compile(
        &Local,
        include_str!("iteration_cases/call_target_denial.raw.js"),
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        assert!(matches!(
            run(Realm::new(&Local, &policy).execute(&program)),
            Err(ExecutionError::Fault(Fault::MissingCapability(
                Capability::Clock
            )))
        ));
    }
}

/// A rejected awaited argument in an async iterator target is a guest
/// completion. The iterator stays open and the enclosing catch runs.
#[test]
fn awaited_call_target() {
    let policy = Policy::default();
    let options = CompileOptions::default();
    let setup = run(compile(
        &Local,
        include_str!("iteration_cases/awaited_call_target.raw.js"),
        options,
        &policy,
    ))
    .unwrap();
    let read = run(compile(
        &Local,
        include_str!("iteration_cases/minimal_resource_loops_6.raw.js"),
        options,
        &policy,
    ))
    .unwrap();
    let realm = Realm::new(&Local, &policy);
    run(realm.execute(&setup)).unwrap();
    while run(realm.run_next_job()).unwrap() {}
    assert_eq!(run(realm.execute(&read)).unwrap(), Value::Number(1.0));
}

/// A finalizer can replace a return with a labeled continue. Each transfer
/// closes only the iterators it leaves, innermost first.
#[test]
fn overridden_nested_return() {
    let source = include_str!("iteration_cases/overridden_nested_return.js");
    assert_eq!(execute(source), Value::Boolean(true));
}
