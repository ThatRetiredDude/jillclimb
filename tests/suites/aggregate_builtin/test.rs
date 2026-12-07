//! Iterator, option and lifetime observables of `AggregateError`.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::thread;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_snapshot_examples::{Encoding, Output};

fn check(source: &str) {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// Prototype, message, inherited cause and iteration are observable
/// in order. Each original method and getter has its required receiver.
#[test]
fn ordered_construction() {
    check(
        r#"
        let trace = "";
        const payload = {};
        const message = { toString() { trace += "M"; return "detail"; } };
        const options = Object.create({
            get cause() { if (this === options) trace += "C"; return payload; }
        });
        const C = Object.bind(null);
        const prototype = {};
        Object.defineProperty(C, "prototype", {
            get: function() { trace += "P"; return prototype; }
        });
        let n = 0;
        const iter = {
            get next() {
                trace += "N";
                return function() {
                    if (this === iter) trace += "S";
                    n += 1;
                    return {
                        get done() { trace += "D"; return n === 3; },
                        get value() { trace += "V"; return payload; }
                    };
                };
            }
        };
        const source = {};
        Object.defineProperty(source, Symbol.iterator, { get: function() {
            trace += "I";
            return function() { if (this === source) trace += "J"; return iter; };
        }});
        const error = Reflect.construct(AggregateError, [source, message, options], C);
        const field = Object.getOwnPropertyDescriptor(error, "errors");
        trace === "PMCIJNSDVSDVSD" && Error.isError(error) &&
            Object.getPrototypeOf(error) === prototype && error.message === "detail" &&
            error.cause === payload && !field.enumerable && field.configurable && field.writable &&
            Array.isArray(field.value) && error.errors === field.value && field.value.length === 2 &&
            field.value[0] === payload && field.value[1] === payload
    "#,
    );
}

/// A failed `IteratorStepValue` propagates the original exception without
/// calling return. A subsequent empty aggregate has no prior entries.
#[test]
fn iterator_throw() {
    check(
        r#"
        const marker = {};
        const iterable = {};
        let n = 0;
        let closed = false;
        iterable[Symbol.iterator] = function() {
            return {
                next() {
                    n += 1;
                    if (n === 1) return { value:42 };
                    return { get value() { throw marker; } };
                },
                return() { closed = true; return {}; }
            };
        };
        let caught;
        try { AggregateError(iterable); } catch (e) { caught = e; }
        const empty = AggregateError([]);
        caught === marker && n === 2 && !closed &&
            empty.errors.length === 0 && !Object.hasOwn(empty,"message") &&
            !Object.hasOwn(empty,"cause")
    "#,
    );
}

/// Abrupt iterator calls and result getters bypass even the lookup of
/// a close method and preserve the original thrown object.
#[test]
fn failed_steps_do_not_read_return() {
    check(
        r#"
        const marker = {};
        let caught = 0, reads = 0;
        function fail() { throw marker; }
        for (const next of [
            fail,
            () => ({ get done() { throw marker; } }),
            () => ({ get value() { throw marker; } })
        ]) {
            const iterator = {
                [Symbol.iterator]() { return this; },
                next,
                get return() { reads++; return fail; }
            };
            try { AggregateError(iterator); }
            catch (e) { if (e === marker) caught++; }
        }
        caught === 3 && reads === 0
    "#,
    );
}

/// Invalid inputs and a throwing inherited cause prevent iteration.
/// Missing and present-but-undefined causes remain distinguishable.
#[test]
fn early_errors() {
    check(
        r#"
        const marker = {};
        const list = {};
        list[Symbol.iterator] = function() { throw 3; };
        const options = Object.create({ get cause() { throw marker; } });
        let count = 0;
        try { AggregateError(list, Symbol.iterator, options); }
        catch (e) { if (e instanceof TypeError) count += 1; }
        try { AggregateError(list, 0, options); }
        catch (e) { if (e === marker) count += 1; }
        try { AggregateError(null); }
        catch (e) { if (e instanceof TypeError) count += 1; }
        const e = new AggregateError([], undefined, { cause: undefined });
        count === 3 && Object.hasOwn(e,"cause") && !Object.hasOwn(e,"message")
    "#,
    );
}

/// The copied list and alias graph survive two different snapshot
/// formats even when the global constructor is no longer accessible.
#[test]
fn restored_aggregate() {
    let policy = Policy::default();
    let first = run(compile(
        &Local,
        r#"
        var shared = {};
        var input = [shared, shared];
        var error = new AggregateError(input, 7, { cause:shared });
        input[1] = 3;
        AggregateError = null;
        "#,
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let later = run(compile(
        &Local,
        r#"
        Error.isError(error) && error.toString() === "AggregateError: 7" &&
            error.errors !== input && error.errors[1] === error.cause &&
            error.cause === shared && error.errors[0] === shared
        "#,
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        run(realm.execute(&first)).unwrap();
        let mut output = Output::new(encoding);
        let checkpoint = realm.snapshot(&mut output).unwrap();
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        for instance in [&realm, &restored] {
            assert_eq!(run(instance.execute(&later)).unwrap(), Value::Boolean(true));
        }
    }
}

/// Nested aggregates use guest frames on a bounded native stack.
/// Re-enabling the frame quota terminates execution outside guest catch.
#[test]
fn nested_frames() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let mut policy = Policy::permissive();
            let program = run(compile(
                &Local,
                r#"
        let depth = 60;
        function nest() {
            if (depth === 0) return "done";
            depth -= 1;
            const entry = { toString:nest };
            try { return AggregateError([entry,entry], entry).message; }
            catch(e) { return "caught"; }
        }
        nest() === "done" && depth === 0
        "#,
                CompileOptions::default(),
                &policy,
            ))
            .unwrap();
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
            policy.set(Resource::Frames, Limit::Finite(30));
            let realm = Realm::new(&Local, &policy);
            assert!(matches!(
                run(realm.execute(&program)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
        })
        .unwrap()
        .join()
        .unwrap();
}
