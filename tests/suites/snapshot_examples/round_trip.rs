//! Restore idle realms with two independent encodings of guest state.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::convert::Infallible;
use std::error::Error;
use std::sync::atomic::{AtomicUsize, Ordering};

use jillclimb::{
    Atom, Budget, Cancellation, Checkpoint, CompileOptions, ExecutionError, Fault, Limit, Policy,
    Realm, Resource, SnapshotError, SnapshotReader, SnapshotRecordError, SnapshotWriter, Stop,
    Value, compile,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Input, Output};

// This signal provides no storage, codec, clock or realm services.
struct Signal {
    calls: AtomicUsize,
    cancel_after: usize,
}

impl Signal {
    fn new(cancel_after: usize) -> Self {
        Self {
            calls: AtomicUsize::new(0),
            cancel_after,
        }
    }
}

impl Cancellation for Signal {
    fn is_cancelled(&self) -> bool {
        self.calls.fetch_add(1, Ordering::Relaxed) >= self.cancel_after
    }
}

/// Both formats resume with the original spent fuel and enforce tighter
/// ceilings. The new host and the protected checkpoint come from the caller.
#[test]
fn snapshots_resume_in_isolation() {
    let policy = Policy::default();
    let program = run(compile(
        &Local,
        "1 + 2 * 3;",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(7.0));
        let mut output = Output::new(encoding);
        let checkpoint = realm.snapshot(&mut output).unwrap();
        let spent = checkpoint.budget().used(Resource::Fuel);
        assert!(spent > 0);
        let host = Local;
        let restored = run(Realm::restore(
            &host,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        assert_eq!(
            run(realm.execute(&program)).unwrap(),
            run(restored.execute(&program)).unwrap()
        );
        let before = realm.snapshot(&mut Output::new(encoding)).unwrap();
        let after = restored.snapshot(&mut Output::new(encoding)).unwrap();
        assert_eq!(
            before.budget().used(Resource::Fuel),
            after.budget().used(Resource::Fuel)
        );

        for limit in [0, spent - 1, spent] {
            let mut stricter = Policy::permissive();
            stricter.set(Resource::Fuel, Limit::Finite(limit));
            let restricted = run(Realm::restore(
                &host,
                &stricter,
                &checkpoint,
                &mut output.input(),
            ))
            .unwrap();
            let saved = restricted.snapshot(&mut Output::new(encoding)).unwrap();
            assert_eq!(saved.budget().used(Resource::Fuel), spent);
            assert_eq!(
                saved.budget().policy().limit(Resource::Fuel),
                Limit::Finite(spent)
            );
            assert!(jillclimb_host::poll(restricted.execute(&program)).is_pending());
        }
        let (_, truncated) = output.bytes().split_last().unwrap();
        assert!(matches!(
            run(Realm::restore(
                &host,
                &policy,
                &checkpoint,
                &mut Input::new(encoding, truncated)
            )),
            Err(SnapshotError::Codec(_))
        ));
    }
}

/// Interleaved generated suffixes do not alias their copied prefixes. Both
/// codecs restore the original property keys, characters and spent fuel.
#[test]
fn interleaved_strings() {
    let initial = r"
        let text = '', prefix = '', lookup = {};
        for (let i = 0; i < 16; ++i) {
            text += String.fromCodePoint(65536 + i, 0xdfff, 0).repeat(32);
            if (i === 7) prefix = text;
        }
        lookup[prefix] = text;
    ";
    let more = r"
        let branched = prefix + String.fromCharCode(64, 65);
        lookup[text.slice(0, 1024)] === text && text.length === 2048
            && branched.length === 1026 && branched.endsWith('@A')
            && text.codePointAt(1024) === 65544 && text.codePointAt(2044) === 65551
            && text.charCodeAt(2046) === 0xdfff && text.charCodeAt(2047) === 0
            && prefix + text.slice(1024) === text
    ";
    let policy = Policy::default();
    let start = run(compile(&Local, initial, CompileOptions::default(), &policy)).unwrap();
    let resume = run(compile(&Local, more, CompileOptions::default(), &policy)).unwrap();
    for policy in [policy, Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let realm = Realm::new(&Local, &policy);
            run(realm.execute(&start)).unwrap();
            let mut data = Output::new(encoding);
            let checkpoint = realm.snapshot(&mut data).unwrap();
            let restored = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut data.input(),
            ))
            .unwrap();
            let [original, resumed] = [&realm, &restored].map(|target| {
                assert_eq!(run(target.execute(&resume)).unwrap(), Value::Boolean(true));
                let end = target.snapshot(&mut Output::new(encoding)).unwrap();
                end.budget().used(Resource::Fuel)
            });
            assert!(original > checkpoint.budget().used(Resource::Fuel));
            assert_eq!(original, resumed);
        }
    }
}

/// The newest string can be a view that ends before the storage cursor.
/// Appending must keep both the original and its view intact across restore.
#[test]
fn append_to_an_interior_string_view() {
    let policy = Policy::default();
    let source = "const raw = 'abc', view = raw.slice(0, 2);";
    let resume = r"
        let key = view + 'x';
        let another = 'xyz'.substring(0, 2) + 'w';
        key === 'abx' && view === 'ab' && raw === 'abc' && another === 'xyw'
    ";
    let start = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let resume = run(compile(&Local, resume, CompileOptions::default(), &policy)).unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        run(realm.execute(&start)).unwrap();
        let mut data = Output::new(encoding);
        let checkpoint = realm.snapshot(&mut data).unwrap();
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut data.input(),
        ))
        .unwrap();
        for target in [&realm, &restored] {
            assert_eq!(run(target.execute(&resume)).unwrap(), Value::Boolean(true));
        }
    }
}

/// Growing one string preserves all earlier values. Restored prefixes can
/// be extended or branched with identical text and resource consumption.
#[test]
fn shared_strings() {
    let initial = r"
        let s = '\uD800', old = '';
        for (var i = 0; i < 2048; ++i) {
            s += 'XY';
            if (i === 127) old = s;
        }
        s += '\uD800';
    ";
    let more = r"
        s += '\uDC00';
        s.length === 4099 && old.length === 257 && old === s.slice(0, 257)
            && old + 'Z' === '\uD800' + 'XY'.repeat(128) + 'Z'
            && s.charCodeAt(0) === 0xd800 && s.codePointAt(4097) === 0x10000
    ";
    let policy = Policy::default();
    let start = run(compile(&Local, initial, CompileOptions::default(), &policy)).unwrap();
    let finish = run(compile(&Local, more, CompileOptions::default(), &policy)).unwrap();
    for policy in [policy, Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let realm = Realm::new(&Local, &policy);
            run(realm.execute(&start)).unwrap();
            let mut data = Output::new(encoding);
            let checkpoint = realm.snapshot(&mut data).unwrap();
            let restored = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut data.input(),
            ))
            .unwrap();
            for target in [&realm, &restored] {
                assert_eq!(run(target.execute(&finish)).unwrap(), Value::Boolean(true));
            }
            let mut original = Output::new(encoding);
            let mut resumed = Output::new(encoding);
            let a = realm.snapshot(&mut original).unwrap();
            let b = restored.snapshot(&mut resumed).unwrap();
            assert!(original.bytes() == resumed.bytes(), "string image changed");
            for &resource in Resource::ALL {
                assert_eq!(a.budget().used(resource), b.budget().used(resource));
            }
        }
    }
}

/// The reader rejects unknown field widths, excess high bits and truncated,
/// overlong or non-minimal variable-length values.
#[test]
fn codecs_check_framing() {
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let atoms = [
            Atom::U8(255),
            Atom::U16(65535),
            Atom::U32(u32::MAX),
            Atom::U64(u64::MAX),
        ];
        let mut output = Output::new(encoding);
        for atom in atoms {
            output.write(atom).unwrap();
        }
        let mut input = output.input();
        for atom in atoms {
            assert_eq!(input.read().unwrap(), Some(atom));
        }
        assert_eq!(input.read().unwrap(), None);
    }
    for bytes in [
        &[3, 1][..],
        &[1, 0x80, 2],
        &[8, 0xff],
        &[8, 0x81, 0],
        &[8, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 2],
    ] {
        Input::new(Encoding::Varint, bytes).read().unwrap_err();
    }
}

/// A bootstrapped heap round-trips its roots and lone surrogates. Snapshot
/// export is excluded during a host read, and replay consumes the same fuel.
#[test]
fn initialized_heap() {
    let policy = Policy::default();
    let program = run(compile(
        &Local,
        r"'\uD800test'",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        let Value::String(id) = run(realm.execute(&program)).unwrap() else {
            panic!("expected a guest string")
        };
        let mut data = Output::new(encoding);
        realm
            .with_string(id, |_| {
                assert!(matches!(
                    realm.snapshot(&mut data),
                    Err(SnapshotError::Busy)
                ));
            })
            .unwrap();
        let checkpoint = realm.snapshot(&mut data).unwrap();
        let host = Local;
        let restored = run(Realm::restore(
            &host,
            &policy,
            &checkpoint,
            &mut data.input(),
        ))
        .unwrap();
        for instance in [&realm, &restored] {
            assert_eq!(run(instance.execute(&program)).unwrap(), Value::String(id));
            instance
                .with_string(id, |units| assert_eq!(units, [0xd800, 116, 101, 115, 116]))
                .unwrap();
        }
        let mut original = Output::new(encoding);
        let before = realm.snapshot(&mut original).unwrap();
        let mut resumed = Output::new(encoding);
        let after = restored.snapshot(&mut resumed).unwrap();
        assert_eq!(original.bytes(), resumed.bytes());
        for &resource in Resource::ALL {
            assert_eq!(
                before.budget().used(resource),
                after.budget().used(resource)
            );
        }
    }
}

/// Restore a populated heap using a small native stack. Guest depth must
/// remain in metered storage even when debug builds retain large futures.
#[test]
fn restore_on_small_stack() {
    let policy = Policy::default();
    let program = run(compile(
        &Local,
        "function f(n){return n+1;} Promise.resolve(1).then(f); 'restored'",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let realm = Realm::new(&Local, &policy);
    let Value::String(id) = run(realm.execute(&program)).unwrap() else {
        panic!("expected string");
    };
    let mut output = Output::new(Encoding::Varint);
    let checkpoint = realm.snapshot(&mut output).unwrap();
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || {
            let restored = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut output.input(),
            ))
            .unwrap();
            restored
                .with_string(id, |units| {
                    assert!(units.iter().copied().eq("restored".encode_utf16()))
                })
                .unwrap();
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Restored lexical aliases name the same mutable object, but mutations
/// cannot escape the isolated instance or affect a second restore.
#[test]
fn aliases_survive_in_isolation() {
    let policy = Policy::default();
    let compile_script =
        |text| run(compile(&Local, text, CompileOptions::default(), &policy)).unwrap();
    let setup = compile_script("let left = {}; let right = left; left.count = 41; right.count");
    let step = compile_script("right.count += 1; left.count");
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let original = Realm::new(&Local, &policy);
        assert_eq!(run(original.execute(&setup)).unwrap(), Value::Number(41.0));
        let mut data = Output::new(encoding);
        let checkpoint = original.snapshot(&mut data).unwrap();
        assert_eq!(run(original.execute(&step)).unwrap(), Value::Number(42.0));
        for _ in 0..2 {
            let restored = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut data.input(),
            ))
            .unwrap();
            assert_eq!(run(restored.execute(&step)).unwrap(), Value::Number(42.0));
        }
        assert_eq!(run(original.execute(&step)).unwrap(), Value::Number(43.0));
    }
}

/// Recreating array indices can point back to the array or forward to a
/// fresh getter. Both encodings preserve these aliases and numeric key order.
#[test]
fn refilled_indices_survive_two_snapshots() {
    let policy = Policy::default();
    let script = |text| run(compile(&Local, text, CompileOptions::default(), &policy)).unwrap();
    let setup = script(
        "
        const items = [0, 1, 2], alias = items, tag = Symbol();
        items.a = 10;
        items[4294967295] = 20;
        items[tag] = 30;
        delete items[1];
        items[1] = 4;
        items.length = 1;
        items.length === 1 && !('1' in alias) && !('2' in alias)
    ",
    );
    let refill = script(
        "
        const box = { ref: alias };
        Object.defineProperty(alias, '1', { get() { return box; }, configurable: true });
        alias[2] = alias;
        delete alias.a;
        alias.a = 40;
        items.length === 3 && items[1] === box && items[2] === alias
    ",
    );
    let verify = script(
        "
        const keys = Reflect.ownKeys(items);
        items === alias && items[1].ref === alias[2] && items[1] === box &&
          items.a === 40 && items[4294967295] === 20 && items[tag] === 30 &&
          keys.length === 7 && keys[6] === tag &&
          keys.slice(0, 6).join() === '0,1,2,length,4294967295,a' &&
          Object.keys(items).join() === '0,2,4294967295,a'
    ",
    );
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let original = Realm::new(&Local, &policy);
        assert_eq!(run(original.execute(&setup)).unwrap(), Value::Boolean(true));
        let mut data = Output::new(encoding);
        let checkpoint = original.snapshot(&mut data).unwrap();
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut data.input(),
        ))
        .unwrap();
        for realm in [&original, &restored] {
            assert_eq!(run(realm.execute(&refill)).unwrap(), Value::Boolean(true));
            let mut next = Output::new(encoding);
            let checkpoint = realm.snapshot(&mut next).unwrap();
            let again = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut next.input(),
            ))
            .unwrap();
            assert_eq!(run(realm.execute(&verify)).unwrap(), Value::Boolean(true));
            assert_eq!(run(again.execute(&verify)).unwrap(), Value::Boolean(true));
        }
    }
}

/// Restore ready and dormant reactions, observe the same drainage and fuel
/// and refuse to publish the staged queue if the destination disallows jobs.
#[test]
fn promise_reactions() {
    let policy = Policy::default();
    let setup = run(compile(
        &Local,
        "let task = Promise.resolve(21).then().then(); task",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let original = Realm::new(&Local, &policy);
        assert!(matches!(
            run(original.execute(&setup)),
            Ok(Value::Object(_))
        ));
        let mut data = Output::new(encoding);
        let checkpoint = original.snapshot(&mut data).unwrap();
        assert_eq!(checkpoint.budget().used(Resource::Jobs), 1);
        let mut restricted = Policy::permissive();
        restricted.set(Resource::Jobs, Limit::Finite(0));
        assert!(matches!(
            run(Realm::restore(
                &Local,
                &restricted,
                &checkpoint,
                &mut data.input()
            )),
            Err(SnapshotError::Fault(Fault::Exhausted(Resource::Jobs)))
        ));
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut data.input(),
        ))
        .unwrap();
        for instance in [&original, &restored] {
            assert!(run(instance.run_next_job()).unwrap());
            assert!(run(instance.run_next_job()).unwrap());
            assert!(!run(instance.run_next_job()).unwrap());
        }
        let mut output = Output::new(encoding);
        let before = original.snapshot(&mut output).unwrap();
        let mut resumed = Output::new(encoding);
        let after = restored.snapshot(&mut resumed).unwrap();
        assert_eq!(output.bytes(), resumed.bytes());
        assert_eq!(
            before.budget().used(Resource::Fuel),
            after.budget().used(Resource::Fuel)
        );
    }
}

/// A REPL can close a turn with both a queued job and a dormant await.
/// A later turn resolves the gate once. Restoring before and after that
/// turn preserves the suspended locals, effect order and spent fuel.
#[test]
fn background_promise_between_turns() {
    let policy = Policy::default();
    let [start, resolve, inspect] = [
        "let release, trace = '';
         const gate = new Promise(resolve => { release = resolve; });
         async function work(seed) {
             trace += 'start';
             const delta = await gate;
             trace += '/wake';
             return seed + delta;
         }
         work(40).then(n => { trace += '/' + n; });
         Promise.resolve().then(() => { trace += '/queued'; });
         trace === 'start'",
        "release(2); release(99); trace === 'start/queued'",
        "trace === 'start/queued/wake/42'",
    ]
    .map(|source| run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap());
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let restore = |realm: &Realm<'_, Local>| {
            let mut data = Output::new(encoding);
            let checkpoint = realm.snapshot(&mut data).unwrap();
            assert_eq!(checkpoint.budget().used(Resource::Jobs), 1);
            run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut data.input(),
            ))
            .unwrap()
        };
        let original = Realm::new(&Local, &policy);
        assert_eq!(run(original.execute(&start)).unwrap(), Value::Boolean(true));
        let dormant = restore(&original);
        for realm in [&original, &dormant] {
            assert!(run(realm.run_next_job()).unwrap());
            assert!(!run(realm.run_next_job()).unwrap());
            assert_eq!(run(realm.execute(&resolve)).unwrap(), Value::Boolean(true));
        }
        let ready = restore(&dormant);
        drop(dormant);
        let [live, restored] = [&original, &ready].map(|realm| {
            assert!(run(realm.run_next_job()).unwrap());
            assert!(run(realm.run_next_job()).unwrap());
            assert!(!run(realm.run_next_job()).unwrap());
            assert_eq!(run(realm.execute(&inspect)).unwrap(), Value::Boolean(true));
            let mut data = Output::new(encoding);
            let checkpoint = realm.snapshot(&mut data).unwrap();
            (checkpoint.budget().used(Resource::Fuel), data)
        });
        assert_eq!(live.0, restored.0);
        assert_eq!(live.1.bytes(), restored.1.bytes());
    }
}

/// A queued callback from one retained program updates a constructor's
/// private binding from another. All aliases observe the restored binding.
#[test]
fn closure_jobs_across_programs() {
    let policy = Policy::default();
    let execute = |realm: &Realm<'_, Local>, text: &str| {
        let program = run(compile(&Local, text, CompileOptions::default(), &policy)).unwrap();
        run(realm.execute(&program)).unwrap()
    };
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let original = Realm::new(&Local, &policy);
        execute(
            &original,
            "function Counter(x){this.add=n=>x+=n;} const c=new Counter(40);",
        );
        execute(
            &original,
            "const step=c.add; let trace=0; Promise.resolve(1).then(step).then(n=>{trace=n;});",
        );
        let mut output = Output::new(encoding);
        let checkpoint = original.snapshot(&mut output).unwrap();
        // Reopening both saved images needs no additional guest work credit.
        let mut tighter = policy.clone();
        for resource in [Resource::VerifyWork, Resource::Fuel] {
            tighter.set(resource, Limit::Finite(checkpoint.budget().used(resource)));
        }
        let restored_at_limit = run(Realm::restore(
            &Local,
            &tighter,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        let at_limit = restored_at_limit
            .snapshot(&mut Output::new(encoding))
            .unwrap();
        for &resource in Resource::ALL {
            assert_eq!(
                at_limit.budget().used(resource),
                checkpoint.budget().used(resource)
            );
        }
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        for realm in [&original, &restored] {
            assert_eq!(execute(realm, "step === c.add"), Value::Boolean(true));
            assert!(run(realm.run_next_job()).unwrap());
            assert!(run(realm.run_next_job()).unwrap());
            assert!(!run(realm.run_next_job()).unwrap());
            assert_eq!(execute(realm, "trace"), Value::Number(41.0));
            assert_eq!(execute(realm, "c.add(1)"), Value::Number(42.0));
            assert_eq!(execute(realm, "step(1)"), Value::Number(43.0));
        }
        let mut before = Output::new(encoding);
        let mut after = Output::new(encoding);
        let a = original.snapshot(&mut before).unwrap();
        let b = restored.snapshot(&mut after).unwrap();
        assert_eq!(before.bytes(), after.bytes());
        for &resource in Resource::ALL {
            assert_eq!(a.budget().used(resource), b.budget().used(resource));
        }
    }
}

/// All three links of a closure must resolve. An invalid scope,
/// function or program is terminal before any restored code can run.
#[test]
fn invalid_closure_references() {
    let policy = Policy::permissive();
    let original = Realm::new(&Local, &policy);
    let program = run(compile(
        &Local,
        "(n => n + 1)",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let Value::Object(id) = run(original.execute(&program)).unwrap() else {
        panic!("expected closure")
    };
    let mut output = Output::new(Encoding::Fixed);
    let checkpoint = original.snapshot(&mut output).unwrap();
    let mut input = output.input();
    let mut data = Vec::new();
    while let Some(atom) = input.read().unwrap() {
        data.push(atom);
    }
    let positions: Vec<_> = data
        .windows(4)
        .enumerate()
        .filter_map(|(at, atoms)| {
            matches!(
                atoms,
                [Atom::U8(12), Atom::U32(0), Atom::U32(0), Atom::U32(_)]
            )
            .then_some(at)
        })
        .collect();
    let [at] = positions.as_slice() else {
        panic!("expected one closure record")
    };
    for offset in 1..=3 {
        let mut bad = Output::new(Encoding::Varint);
        for (i, atom) in data.iter().enumerate() {
            bad.write(if i == at + offset {
                Atom::U32(u32::MAX)
            } else {
                *atom
            })
            .unwrap();
        }
        let Err(error) = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut bad.input(),
        )) else {
            panic!("invalid closure link published a realm");
        };
        assert!(
            matches!(error, SnapshotError::Record(SnapshotRecordError::Reference)),
            "link {offset} got {error:?}"
        );
        assert_eq!(
            error.source().unwrap().downcast_ref(),
            Some(&SnapshotRecordError::Reference)
        );
        assert_eq!(error.to_string(), "invalid snapshot reference");
    }
    let valid = run(Realm::restore(
        &Local,
        &policy,
        &checkpoint,
        &mut output.input(),
    ))
    .unwrap();
    assert_eq!(
        run(valid.call(id, Value::Undefined, &[Value::Number(2.0)])).unwrap(),
        Value::Number(3.0)
    );
}

/// Both formats retain one private module environment for live closures.
/// The destination can restrict module creation without resetting usage.
#[test]
fn module_captures() {
    let policy = Policy::default();
    let globals = run(compile(
        &Local,
        "let next, read;",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let options = CompileOptions {
        goal: jillclimb::Goal::Module,
        strict: false,
    };
    let module = run(compile(
        &Local,
        "export let value=41; next=step; read=()=>value; export function step(){return ++value;}",
        options,
        &policy,
    ))
    .unwrap();
    let next = run(compile(
        &Local,
        "next()",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let read = run(compile(
        &Local,
        "read()",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let original = Realm::new(&Local, &policy);
        run(original.execute(&globals)).unwrap();
        run(original.execute(&module)).unwrap();
        let mut output = Output::new(encoding);
        let checkpoint = original.snapshot(&mut output).unwrap();
        assert_eq!(checkpoint.budget().used(Resource::Modules), 1);
        let mut stricter = Policy::permissive();
        stricter.set(Resource::Modules, Limit::Finite(0));
        assert!(matches!(
            run(Realm::restore(
                &Local,
                &stricter,
                &checkpoint,
                &mut output.input()
            )),
            Err(SnapshotError::Fault(Fault::Exhausted(Resource::Modules)))
        ));
        stricter.set(Resource::Modules, Limit::Finite(1));
        let restored = run(Realm::restore(
            &Local,
            &stricter,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        assert_eq!(run(restored.execute(&next)).unwrap(), Value::Number(42.0));
        assert_eq!(run(original.execute(&read)).unwrap(), Value::Number(41.0));
        assert_eq!(run(original.execute(&next)).unwrap(), Value::Number(42.0));
        assert_eq!(run(restored.execute(&read)).unwrap(), Value::Number(42.0));
        assert!(matches!(
            run(restored.execute(&module)),
            Err(ExecutionError::Fault(Fault::Exhausted(Resource::Modules)))
        ));
    }
}

/// Properties, lexical aliases and queued reactions retain one integer
/// identity. Both formats restore the same canonical limbs and spent fuel.
#[test]
fn bigint_references() {
    let policy = Policy::default();
    let compile_script =
        |text| run(compile(&Local, text, CompileOptions::default(), &policy)).unwrap();
    let setup = compile_script(
        "let n = BigInt('-18446744073709551617'); let obj = { n: n }; Promise.resolve(n).then(v => { obj.settled = v; }); n",
    );
    let step = compile_script("obj.n === n && n === BigInt('-18446744073709551617')");
    let settled = compile_script("obj.settled === n");
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let original = Realm::new(&Local, &policy);
        let Value::BigInt(id) = run(original.execute(&setup)).unwrap() else {
            panic!("expected integer")
        };
        let mut output = Output::new(encoding);
        let checkpoint = original.snapshot(&mut output).unwrap();
        let host = Local;
        let restored = run(Realm::restore(
            &host,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        for instance in [&original, &restored] {
            instance
                .with_bigint(id, |negative, limbs| {
                    assert!(negative);
                    assert_eq!(limbs, [1, 0, 1]);
                    assert!(matches!(
                        instance.snapshot(&mut Output::new(encoding)),
                        Err(SnapshotError::Busy)
                    ));
                })
                .unwrap();
            assert_eq!(run(instance.execute(&step)).unwrap(), Value::Boolean(true));
            assert!(run(instance.run_next_job()).unwrap());
            assert!(!run(instance.run_next_job()).unwrap());
            assert_eq!(
                run(instance.execute(&settled)).unwrap(),
                Value::Boolean(true)
            );
        }
        let mut before = Output::new(encoding);
        let mut after = Output::new(encoding);
        let a = original.snapshot(&mut before).unwrap();
        let b = restored.snapshot(&mut after).unwrap();
        assert_eq!(before.bytes(), after.bytes());
        for &resource in Resource::ALL {
            assert_eq!(a.budget().used(resource), b.budget().used(resource));
        }
    }
}

/// Each integer reference must resolve, even when all quotas are disabled.
#[test]
fn invalid_bigint_references() {
    let policy = Policy::permissive();
    let program = run(compile(
        &Local,
        "let n = 42n; let box = { n: n }; Promise.resolve(n); n",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let realm = Realm::new(&Local, &policy);
    let Value::BigInt(id) = run(realm.execute(&program)).unwrap() else {
        panic!("expected integer")
    };
    let mut output = Output::new(Encoding::Fixed);
    let checkpoint = realm.snapshot(&mut output).unwrap();
    let mut input = output.input();
    let mut data = Vec::new();
    while let Some(atom) = input.read().unwrap() {
        data.push(atom);
    }
    let mut count = 0;
    for (at, pair) in data.windows(2).enumerate() {
        // Value tag 8 occurs in the property, binding and Promise result.
        if pair != [Atom::U8(8), Atom::U32(id.index())] {
            continue;
        }
        count += 1;
        let mut bad = Output::new(Encoding::Varint);
        for (index, &atom) in data.iter().enumerate() {
            bad.write(if index == at + 1 {
                Atom::U32(u32::MAX)
            } else {
                atom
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
    assert!(count >= 3);
    let restored = run(Realm::restore(
        &Local,
        &policy,
        &checkpoint,
        &mut output.input(),
    ))
    .unwrap();
    restored
        .with_bigint(id, |negative, words| {
            assert!(!negative);
            assert_eq!(words, [42]);
        })
        .unwrap();
}

/// A function scope must agree with its callee's capture and this mode.
/// Arrows inherit receivers, and sloppy calls always bind objects.
#[test]
fn restored_function_scope() {
    let policy = Policy::permissive();
    let original = Realm::new(&Local, &policy);
    let program = run(compile(
        &Local,
        // The first invocation must escape so its scope survives a return.
        "(function() { let arrow; return function() { return arrow ??= () => this; }; })()",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let Value::Object(callee) = run(original.execute(&program)).unwrap() else {
        panic!("expected function");
    };
    let Value::Object(arrow) = run(original.call(callee, Value::Undefined, &[])).unwrap() else {
        panic!("expected arrow");
    };
    let mut output = Output::new(Encoding::Fixed);
    let checkpoint = original.snapshot(&mut output).unwrap();
    let mut input = output.input();
    let mut records = Vec::new();
    while let Some(record) = input.read().unwrap() {
        records.push(record);
    }
    let mut positions = records
        .windows(3)
        .enumerate()
        .filter_map(|(index, window)| {
            matches!(window, [Atom::U8(7), Atom::U32(parent), Atom::U32(id)]
            if *parent != 0 && *id == callee.index())
            .then_some(index)
        });
    let scope = positions.next().unwrap();
    assert!(positions.next().is_none());
    for (offset, replacement) in [
        (1, &[Atom::U32(0)][..]),
        (2, &[Atom::U32(arrow.index())][..]),
        // BigInt zero is a valid primitive with the same encoded width.
        (3, &[Atom::U8(8), Atom::U32(0)][..]),
    ] {
        let mut altered = records.clone();
        let start = scope + offset;
        altered[start..start + replacement.len()].copy_from_slice(replacement);
        let mut invalid = Output::new(Encoding::Varint);
        for atom in altered {
            invalid.write(atom).unwrap();
        }
        assert!(matches!(
            run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut invalid.input()
            )),
            Err(SnapshotError::Record(SnapshotRecordError::Reference))
        ));
    }
    let copy = run(Realm::restore(
        &Local,
        &policy,
        &checkpoint,
        &mut output.input(),
    ))
    .unwrap();
    assert_eq!(
        run(copy.call(callee, Value::Undefined, &[])).unwrap(),
        Value::Object(arrow)
    );
}

/// Strict calls can capture a primitive receiver in an escaping arrow.
/// Restoring either encoding preserves the original value.
#[test]
fn strict_receiver() {
    let policy = Policy::default();
    let program = run(compile(
        &Local,
        "(function() { 'use strict'; return () => this; }).call(7)",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        let Value::Object(arrow) = run(realm.execute(&program)).unwrap() else {
            panic!("expected arrow");
        };
        let mut output = Output::new(encoding);
        let checkpoint = realm.snapshot(&mut output).unwrap();
        let copy = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        for target in [&realm, &copy] {
            assert_eq!(
                run(target.call(arrow, Value::Null, &[])).unwrap(),
                Value::Number(7.0)
            );
        }
    }
}

/// Construction requires an object receiver and a constructable
/// new.target. A guest arrow retaining the receiver survives both encodings.
#[test]
fn constructor_scope_and_wrong_target() {
    let policy = Policy::permissive();
    let original = Realm::new(&Local, &policy);
    let eval = |src: &str| {
        let code = run(compile(&Local, src, CompileOptions::default(), &policy)).unwrap();
        run(original.execute(&code)).unwrap()
    };
    let Value::Object(class) =
        eval("class C {constructor(){this.show=()=>this}} var obj=new C(); C")
    else {
        panic!()
    };
    let Value::Object(arrow) = eval("obj.show") else {
        panic!()
    };
    let Value::String(string) = eval("'z'") else {
        panic!()
    };
    let object = eval("obj");
    for format in [Encoding::Fixed, Encoding::Varint] {
        let mut data = Output::new(format);
        let checkpoint = original.snapshot(&mut data).unwrap();
        let copy = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut data.input(),
        ))
        .unwrap();
        assert_eq!(
            run(copy.call(arrow, Value::Undefined, &[])).unwrap(),
            object
        );
        let mut input = data.input();
        let mut records = Vec::new();
        while let Some(atom) = input.read().unwrap() {
            records.push(atom);
        }
        let at=records.windows(7).position(|row|matches!(row,[Atom::U8(7),Atom::U32(_),Atom::U32(callee),Atom::U8(6),Atom::U32(_),Atom::U8(1),Atom::U32(target)] if *callee==class.index() && *target==class.index())).unwrap();
        for receiver in [true, false] {
            let mut bad = records.clone();
            if receiver {
                bad[at + 3] = Atom::U8(5);
                bad[at + 4] = Atom::U32(string.index());
            } else {
                bad[at + 6] = Atom::U32(arrow.index());
            }
            let mut data = Output::new(format);
            for atom in bad {
                data.write(atom).unwrap();
            }
            assert!(matches!(
                run(Realm::restore(
                    &Local,
                    &policy,
                    &checkpoint,
                    &mut data.input()
                )),
                Err(SnapshotError::Record(SnapshotRecordError::Reference))
            ));
        }
    }
}

/// Reconstructing protected current metadata needs only cancellation.
/// Every interrupted copy leaves the original usable and preserves the first stop.
#[test]
fn checkpoint_construction_needs_only_cancellation() {
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Fuel, Limit::Finite(1));
        let mut used = Budget::new(&policy);
        let running = Signal::new(usize::MAX);
        used.spend(&running, Resource::Jobs, 3).unwrap();
        used.spend(&running, Resource::Fuel, 1).unwrap();
        for count in 0..Resource::ALL.len() {
            let result = Checkpoint::from_trusted_parts(&Signal::new(count), &used, 4);
            let error: Fault<Infallible> = result.unwrap_err();
            assert_eq!(error, Fault::Cancelled);
        }
        let copy = Checkpoint::from_trusted_parts(&running, &used, 4).unwrap();
        assert_eq!(copy.budget().policy(), &policy);
        assert_eq!(copy.budget().used(Resource::Fuel), 1);
        assert_eq!(copy.bytes(), 4);
        for &resource in Resource::ALL {
            assert_eq!(copy.budget().used(resource), used.used(resource));
        }
        assert_eq!(
            used.spend(&running, Resource::Fuel, 1),
            Err(Stop::Exhausted(Resource::Fuel))
        );
        let cancelled = Signal::new(0);
        assert_eq!(
            Checkpoint::from_trusted_parts(&cancelled, &used, 4).unwrap_err(),
            Fault::Exhausted(Resource::Fuel)
        );
        assert_eq!(cancelled.calls.load(Ordering::Relaxed), 0);
    }
}

/// Flag-only property queries must not leave a private typed-array element
/// in a descriptor or the integer store after its backing bytes are erased.
#[test]
fn private_typed_array_elements() {
    const SECRET: u8 = 91;
    // An intentional read checks that the marker is detectable in this format.
    const READ: &str = "(globalThis.saved = Object.getOwnPropertyDescriptor(p, '0').value) > 0";
    let policy = Policy::default();
    let mut leaks = Vec::new();
    for (view, marker) in [
        ("BigUint64Array", Atom::U32(u32::from_ne_bytes([SECRET; 4]))),
        ("Float64Array", Atom::U64(u64::from_ne_bytes([SECRET; 8]))),
    ] {
        for probe in [
            READ,
            "Object.keys(a).length === 1",
            "Object.keys(p).length === 1",
            "(() => { let n = 0; for (let k in a) n++; return n === 1; })()",
            "(() => { let n = 0; for (let k in p) n++; return n === 1; })()",
            "new Proxy(a, {get() {}})[0] === undefined",
            "Reflect.ownKeys(new Proxy(a, {ownKeys() {return [];}})).length === 0",
            "!Reflect.has(new Proxy(a, {has() {return false;}}), '0')",
            "Reflect.deleteProperty(new Proxy(a, {deleteProperty() {return true;}}), '0')",
            "Reflect.defineProperty(new Proxy(a, {defineProperty() {return true;}}), '0', {value: 2n})",
            "Reflect.set(new Proxy(a, {set() {return true;}}), '0', 2n)",
            "!Reflect.set(a, '0', 2n, Object.freeze({}))",
            "!Reflect.set({0: 2n}, '0', 2n, new Proxy(a, {defineProperty() {return false;}}))",
            "!Object.isFrozen(Object.preventExtensions(p))",
            "!Object.isSealed(Object.preventExtensions(p))",
            "a.__lookupGetter__('0') === undefined",
            "p.__lookupSetter__('0') === undefined",
            "a.propertyIsEnumerable('0')",
            "Object.hasOwn(p, '0')",
            "!Object.hasOwn(Object.assign({}, hidden), '0')",
            "!Object.hasOwn(Object.defineProperties({}, hidden), '0')",
            "!Object.hasOwn({...hidden}, '0')",
            "Iterator.zipKeyed(hidden).next().done",
        ] {
            let script = format!(
                r#"
            const a = new {view}(1);
            const bytes = new Uint8Array(a.buffer);
            bytes.fill({SECRET});
            const p = new Proxy(a, {{}});
            const hidden = new Proxy(a, {{
                getOwnPropertyDescriptor() {{ return {{ configurable: true }}; }}
            }});
            const result = {probe};
            bytes.fill(0);
            result
        "#
            );
            let program =
                run(compile(&Local, &script, CompileOptions::default(), &policy)).unwrap();
            let realm = Realm::new(&Local, &policy);
            assert_eq!(
                run(realm.execute(&program)).unwrap(),
                Value::Boolean(true),
                "{view}: {probe}"
            );
            let mut bytes = Output::new(Encoding::Fixed);
            realm.snapshot(&mut bytes).unwrap();
            let mut input = bytes.input();
            let mut retained = false;
            while let Some(atom) = input.read().unwrap() {
                if atom == marker {
                    retained = true;
                    break;
                }
            }
            if probe == READ {
                assert!(retained, "missing deliberately saved {view} element");
            } else if retained {
                leaks.push((view, probe));
            }
        }
    }
    assert!(leaks.is_empty(), "saved private values after {leaks:#?}");
}
