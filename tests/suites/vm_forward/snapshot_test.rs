//! Bound functions in idle snapshots through both embedding codecs.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Atom, CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, SnapshotError,
    SnapshotReader, SnapshotRecordError, SnapshotWriter, Value, compile,
};
use jillclimb_snapshot_examples::{Encoding, Output};

/// Uninterrupted and restored calls preserve the bound receiver, argument
/// aliases and prefix order. A stricter frame budget still stops the call.
#[test]
fn bound_aliases() {
    let policy = Policy::default();
    let compile_script =
        |text: &str| run(compile(&Local, text, CompileOptions::default(), &policy)).unwrap();
    let init = compile_script(
        r#"
        const shared = { value: 10 };
        function f(ref, tens, ones) {
            if (this !== shared || ref !== shared) throw 1;
            this.value = this.value + tens * 10 + ones;
            return this.value;
        }
        const bound = f.bind(shared, shared).bind({}, 2);
        const alias = bound;
        "#,
    );
    let call = compile_script("if (bound !== alias) throw 2; alias(3)");
    let read = compile_script("shared.value");
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let original = Realm::new(&Local, &policy);
        run(original.execute(&init)).unwrap();
        let mut output = Output::new(encoding);
        let checkpoint = original.snapshot(&mut output).unwrap();
        let restore = |limits: &Policy| {
            run(Realm::restore(
                &Local,
                limits,
                &checkpoint,
                &mut output.input(),
            ))
            .unwrap()
        };
        let restored = restore(&policy);
        assert_eq!(run(restored.execute(&call)).unwrap(), Value::Number(33.0));
        assert_eq!(run(original.execute(&read)).unwrap(), Value::Number(10.0));
        assert_eq!(run(original.execute(&call)).unwrap(), Value::Number(33.0));
        assert_eq!(run(restored.execute(&read)).unwrap(), Value::Number(33.0));

        let mut limits = Policy::default();
        limits.set(Resource::Frames, Limit::Finite(2));
        let restricted = restore(&limits);
        assert!(matches!(
            run(restricted.execute(&call)),
            Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
        ));
    }
}

/// The receiver and prefix may refer to separate arbitrary-precision
/// integers. Both handles must resolve in the restored integer store.
#[test]
fn bound_integers() {
    let policy = Policy::default();
    let code = r#"
        function add(x) { "use strict"; return this + x; }
        const bound = add.bind(1234567890123456789012345n, -1234567890123456789012344n);
    "#;
    let init = run(compile(&Local, code, CompileOptions::default(), &policy)).unwrap();
    let check = run(compile(
        &Local,
        "bound() === 1n",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let original = Realm::new(&Local, &policy);
        run(original.execute(&init)).unwrap();
        let mut output = Output::new(encoding);
        let checkpoint = original.snapshot(&mut output).unwrap();
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        for realm in [&original, &restored] {
            assert_eq!(run(realm.execute(&check)).unwrap(), Value::Boolean(true));
        }

        // Corrupt each private integer handle independently. Locate the
        // adjacent receiver and argument using their typed record tags.
        let mut data = Vec::new();
        let mut input = output.input();
        while let Some(atom) = input.read().unwrap() {
            data.push(atom);
        }
        let mut pairs = data.windows(6).enumerate().filter_map(|(at, atoms)| {
            matches!(
                atoms,
                [
                    Atom::U8(7),
                    Atom::U8(8),
                    Atom::U32(_),
                    Atom::U8(7),
                    Atom::U8(8),
                    Atom::U32(_)
                ]
            )
            .then_some(at)
        });
        let at = pairs.next().unwrap();
        assert!(pairs.next().is_none());
        for position in [at + 2, at + 5] {
            let mut bad = Output::new(encoding);
            for (index, atom) in data.iter().enumerate() {
                bad.write(if index == position {
                    Atom::U32(u32::MAX)
                } else {
                    *atom
                })
                .unwrap();
            }
            assert!(matches!(
                run(Realm::restore(
                    &Local,
                    &policy,
                    &checkpoint,
                    &mut bad.input()
                )),
                Err(SnapshotError::Record(SnapshotRecordError::Reference))
            ));
        }
    }
}

/// A bound constructor used as the alternate new.target escapes through a
/// lexical arrow. Restore must validate its private target chain.
#[test]
fn escaped_bound_target() {
    let policy = Policy::default();
    let compile_script =
        |text: &str| run(compile(&Local, text, CompileOptions::default(), &policy)).unwrap();
    let init = compile_script(
        r#"
        function Target() {}
        function Factory() { this.read = () => new.target; }
        const alternate = Target.bind(null).bind(null);
        const saved = Reflect.construct(Factory, [], alternate);
        "#,
    );
    let check = compile_script("saved.read() === alternate");
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let original = Realm::new(&Local, &policy);
        run(original.execute(&init)).unwrap();
        let mut output = Output::new(encoding);
        let checkpoint = original.snapshot(&mut output).unwrap();
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        for realm in [&original, &restored] {
            assert_eq!(run(realm.execute(&check)).unwrap(), Value::Boolean(true));
        }
    }
}
