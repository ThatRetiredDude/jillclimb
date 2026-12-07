//! Public execution regressions for function declaration instantiation.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ErrorKind, ExecutionError, Policy, Realm, Value, compile,
};

fn value(source: &str) -> Value {
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy))
        .unwrap_or_else(|error| panic!("compiling {source} failed with {error}"));
    let realm = Realm::new(&Local, &policy);
    run(realm.execute(&program))
        .unwrap_or_else(|error| panic!("executing {source} failed with {error}"))
}

/// Defaults capture parameter cells. Overlapping body variables initially
/// copy their values and subsequent writes change only the body cells.
#[test]
fn parameter_closures() {
    for directive in ["", "'use strict';"] {
        let source = format!(
            "{directive}
            function f(x=1, get=()=>x) {{ var x; x += 1; return 10*get()+x; }}
            f()"
        );
        assert_eq!(value(&source), Value::Number(12.0));
    }
    assert_eq!(
        value("let y=9; function f(get=()=>y) { var y=3; return 10*get()+y; } f()"),
        Value::Number(93.0)
    );
    assert_eq!(
        value("const f = (x=2, get=()=>x) => x+get(); f()"),
        Value::Number(4.0)
    );
}

/// A repeated name takes the last value even if the final argument is
/// absent. Pattern parameters and rest values can also share a body variable.
#[test]
fn shared_parameters() {
    assert_eq!(
        value("function f(x,x) { var x; return x; } f(1)"),
        Value::Undefined
    );
    assert_eq!(
        value("function f({x},...args) { var x; return x + args[0]; } f({x:1}, 4)"),
        Value::Number(5.0)
    );
}

/// The last hoisted definition wins. Parameter captures retain their value
/// and a block function cannot overwrite a formal through Annex B.
#[test]
fn replaced_functions() {
    let source = "function outer(f=7, get=()=>f) {
        async function* f(){yield 1}
        function f(){return get()+2}
        { function f(){return 99} }
        return f();
    } outer()";
    assert_eq!(value(source), Value::Number(9.0));
}

/// Hoisted functions capture body lexicals. A caught exception restores
/// the body's environment, including its parameters and variables.
#[test]
fn captured_body_lexicals() {
    let source = "function f(x=3) {
        var x;
        function g(){ return y; }
        let y=x;
        try { let y=99; throw 4; }
        catch (e) { return g()+y+e; }
    } f()";
    assert_eq!(value(source), Value::Number(10.0));
}

/// An initializer cannot read a later parameter before its binding is
/// initialized, even when a global of the same name exists.
#[test]
fn parameter_temporal_dead_zone() {
    let source = "let b=9; function f(a=b, b=1) { return a; } f()";
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    let Err(ExecutionError::Exception(error)) = run(realm.execute(&program)) else {
        panic!("missing parameter reference error");
    };
    assert_eq!(realm.error_kind(error).unwrap(), Some(ErrorKind::Reference));
}

/// A parameter with no body declaration stays visible through its
/// original cell, including to closures constructed by later defaults.
#[test]
fn writes_reach_parameter_captures() {
    for prefix in ["", "'use strict';"] {
        let source = format!("{prefix} function f(a=1, b=()=>a) {{ a++; return b(); }} f()");
        assert_eq!(value(&source), Value::Number(2.0));
    }
}

/// A grouped class default has its inferred name before static initialization
/// and captures the mutable parameter. Only the explicit function name binds.
#[test]
fn inferred_names_and_inner_bindings() {
    let source = "function inspect(
        C = ((class { static seen = this.name; static read() { return C } })),
        f = (function Inner() { return Inner })
    ) {
        const saved = C, original = f, key = Symbol('read');
        const object = { [key]: (() => saved.read()), indirect: (0, function(){}) };
        C = 42;
        f = null;
        return saved.seen === 'C' && original.name === 'Inner' && original() === original &&
            object[key].name === '[read]' && object[key]() === 42 && object.indirect.name === '';
    } inspect()";
    assert_eq!(value(source), Value::Boolean(true));
}

/// A computed property uses one converted key for both naming and storage.
/// Static fields can observe the inferred name and then replace it.
#[test]
fn computed_class_name() {
    let source = "const symbol = Symbol('tag');
        let calls = 0;
        const key = { [Symbol.toPrimitive]() { return ++calls === 1 ? symbol : 'other' } };
        const object = { [key]: class { static seen = this.name; static name = 'changed' } };
        calls === 1 && object[symbol].seen === '[tag]' &&
            object[symbol].name === 'changed' && !('other' in object)";
    assert_eq!(value(source), Value::Boolean(true));
}

/// Grouping an assignment target prevents name inference. Looking up the
/// descriptor cannot supply a name to a function nested in a compound RHS.
#[test]
fn anonymous_assignment_values() {
    let source = "let x, y;
        [(x) = () => 1, y = (() => 2)] = [];
        const a = (0, () => 3);
        const b = true ? (() => 4) : null;
        x.name === '' && y.name === 'y' &&
            Object.getOwnPropertyDescriptor(a, 'name').value === '' &&
            Object.getOwnPropertyDescriptor(b, 'name').value === ''";
    assert_eq!(value(source), Value::Boolean(true));
}
