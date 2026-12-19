//! Resume suspended functions and generators through both public snapshot encodings.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::collections::TryReserveError;
use std::convert::Infallible;

use jillclimb::{
    Atom, CompileOptions, ExecutionError, Fault, Goal, Limit, Policy, Realm, Resource,
    SnapshotError, SnapshotReader, SnapshotRecordError, SnapshotWriter, Value, ValueHandle,
    compile,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

#[derive(Clone, Default)]
struct Stream {
    atoms: Vec<Atom>,
    cursor: usize,
}

impl Stream {
    fn unique(&self, pattern: &[Atom]) -> usize {
        let mut matches = self
            .atoms
            .windows(pattern.len())
            .enumerate()
            .filter_map(|(at, window)| (window == pattern).then_some(at));
        let start = matches
            .next()
            .unwrap_or_else(|| panic!("missing {pattern:?}"));
        assert!(matches.next().is_none(), "ambiguous {pattern:?}");
        start
    }

    fn reject(
        &self,
        policy: &Policy,
        checkpoint: &jillclimb::Checkpoint,
        edits: &[(usize, Atom)],
        expected: &SnapshotError<TryReserveError, Infallible>,
    ) {
        let mut bad = self.clone();
        for &(at, atom) in edits {
            bad.atoms[at] = atom;
        }
        let error = run(Realm::restore(&Local, policy, checkpoint, &mut bad)).err();
        assert_eq!(error.as_ref(), Some(expected), "{edits:?}");
    }

    fn frame(&self, value: Value) -> usize {
        let Value::Object(owner) = value else {
            panic!("expected a generator")
        };
        self.atoms.windows(4).rposition(|window| {
            matches!(window, [Atom::U32(id),Atom::U64(_),Atom::U64(_),Atom::U8(0)] if *id==owner.index())
        }).unwrap()
    }
    fn frames(&self, kind: u8) -> Vec<usize> {
        self.atoms
            .windows(10)
            .enumerate()
            .filter_map(|(i, window)| {
                let [
                    Atom::U32(_),
                    Atom::U64(_),
                    Atom::U64(_),
                    Atom::U8(tag),
                    fields @ ..,
                ] = window
                else {
                    return None;
                };
                (*tag == kind && fields.iter().all(|a| matches!(a, Atom::U32(_)))).then_some(i)
            })
            .collect()
    }

    fn slots(&self, at: usize) -> Vec<usize> {
        let (Atom::U64(args), Atom::U64(regs)) = (self.atoms[at + 1], self.atoms[at + 2]) else {
            panic!("expected a parked window")
        };
        let mut slots = Vec::new();
        let mut next = at + 10;
        for _ in 0..args + regs {
            slots.push(next);
            let Atom::U8(tag) = self.atoms[next] else {
                panic!("expected a value tag")
            };
            next += if tag < 4 { 1 } else { 2 };
        }
        slots
    }
}

impl SnapshotWriter for Stream {
    type Error = Infallible;
    fn write(&mut self, atom: Atom) -> Result<(), Self::Error> {
        self.atoms.push(atom);
        Ok(())
    }
}

impl SnapshotReader for Stream {
    type Error = Infallible;
    fn read(&mut self) -> Result<Option<Atom>, Self::Error> {
        let value = self.atoms.get(self.cursor).copied();
        self.cursor += 1;
        Ok(value)
    }
}

#[derive(Clone, Copy)]
enum Check<'a> {
    Script(&'a str),
    Jobs,
}

fn execute(realm: &Realm<'_, Local>, source: &str) -> Value {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|error| panic!("compile {source} failed with {error}"));
    run(realm.execute(&program))
        .unwrap_or_else(|error| panic!("execute {source} failed with {error}"))
}

fn replay(init: &str, checks: &[&str]) {
    let steps: Vec<_> = checks.iter().map(|s| Check::Script(s)).collect();
    replay_steps(init, &steps);
}

/// Two pending evaluations of one module retain separate catch bindings
/// and settle their own promises even across repeated idle restores.
#[test]
fn module_handlers_keep_result_identity() {
    use std::pin::pin;

    let options = CompileOptions {
        goal: Goal::Module,
        strict: false,
    };
    let source = include_str!("cases/module_handlers_keep_result_identity.js");
    let module = run(pin!(compile(&Local, source, options, &Policy::default()))).unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        for codecs in [
            [Encoding::Fixed, Encoding::Varint],
            [Encoding::Varint, Encoding::Fixed],
        ] {
            let live = Realm::new(&Local, &policy);
            let setup = include_str!("cases/module_handlers_keep_result_identity_setup.js");
            let setup = run(pin!(compile(
                &Local,
                setup,
                CompileOptions::default(),
                &Policy::default()
            )))
            .unwrap();
            let reason = run(pin!(live.execute_owned_object(&setup)))
                .unwrap()
                .unwrap();
            let start = || {
                run(pin!(live.execute_owned_object(&module)))
                    .unwrap()
                    .unwrap()
            };
            let roots = [start(), start(), reason];
            let [a, b, _] = roots.each_ref().map(|h| live.object_handle(h).unwrap());
            assert_ne!(a, b);
            assert_eq!(live.promise_result(a).unwrap(), None);
            assert_eq!(live.promise_result(b).unwrap(), None);
            let mut stream = Output::new(codecs[0]);
            let mut saved = live.snapshot(&mut stream).unwrap();
            let mut handles = roots.each_ref().map(|h| saved.object(h.key()).unwrap());
            // Keep the restore and two job futures out of the frame that owns
            // the codecs and checkpoints. Local completes each on the first poll.
            let restore = |saved: &jillclimb::Checkpoint, stream: &Output| {
                let mut reader = stream.input();
                run(pin!(Realm::restore(&Local, &policy, saved, &mut reader))).unwrap()
            };
            let next = |realm: &Realm<'_, Local>| run(pin!(realm.run_next_job())).unwrap();
            let mut jobs = 0;
            loop {
                let copy = restore(&saved, &stream);
                let restored = handles.map(|h| copy.restored_object(h).unwrap());
                let ready = next(&live);
                assert_eq!(next(&copy), ready);
                if !ready {
                    for (realm, roots) in [(&live, &roots), (&copy, &restored)] {
                        let [a, b, reason] =
                            roots.each_ref().map(|h| realm.object_handle(h).unwrap());
                        assert_ne!(a, b);
                        assert_eq!(
                            realm.promise_result(a).unwrap(),
                            Some(ValueHandle::Undefined)
                        );
                        assert!(matches!(realm.promise_result(b),
                            Err(ExecutionError::Exception(value)) if value == ValueHandle::Object(reason)));
                        let result =
                            include_str!("cases/module_handlers_keep_result_identity_2.js");
                        assert_eq!(execute(realm, result), Value::Boolean(true));
                    }
                    break;
                }
                jobs += 1;
                assert!(jobs <= 12);
                let codec = codecs[jobs % 2];
                let mut reference = Output::new(codec);
                let expected = live.snapshot(&mut reference).unwrap();
                stream = Output::new(codec);
                saved = copy.snapshot(&mut stream).unwrap();
                handles = restored.each_ref().map(|h| saved.object(h.key()).unwrap());
                assert_eq!(stream.bytes(), reference.bytes());
                for &resource in Resource::ALL {
                    assert_eq!(
                        saved.budget().used(resource),
                        expected.budget().used(resource)
                    );
                }
            }
        }
    }
}

/// Identical pending module bodies still have distinct scopes and result
/// capabilities. Neither their owners nor their windows are interchangeable.
#[test]
fn reject_crossed_module_frames() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let options = CompileOptions {
            goal: Goal::Module,
            strict: false,
        };
        let code = run(compile(
            &Local,
            include_str!("cases/reject_crossed_module_frames.js"),
            options,
            &policy,
        ))
        .unwrap();
        let start = || run(realm.execute_owned_object(&code)).unwrap().unwrap();
        let roots = [start(), start()];
        let mut stream = Stream::default();
        let checkpoint = realm.snapshot(&mut stream).unwrap();
        let frames: Vec<_> = stream
            .atoms
            .windows(8)
            .enumerate()
            .filter_map(|(i, fields)| {
                matches!(
                    fields,
                    [
                        Atom::U32(_),
                        Atom::U64(0),
                        Atom::U64(_),
                        Atom::U8(6),
                        Atom::U32(_),
                        Atom::U32(_),
                        Atom::U32(_),
                        Atom::U32(_)
                    ]
                )
                .then_some(i)
            })
            .collect();
        let [left, right] = frames[..] else {
            panic!("missing parked frames")
        };
        let Atom::U64(regs) = stream.atoms[left + 2] else {
            panic!("missing registers")
        };
        for (offset, replacement) in [
            (0, stream.atoms[right]),
            (2, Atom::U64(regs - 1)),
            (3, Atom::U8(2)),
            (4, Atom::U32(0)),
            (5, Atom::U32(0)),
            (6, stream.atoms[right + 6]),
            (7, Atom::U32(0)),
        ] {
            let mut bad = stream.clone();
            bad.atoms[left + offset] = replacement;
            assert!(
                matches!(
                    run(Realm::restore(&Local, &policy, &checkpoint, &mut bad)),
                    Err(SnapshotError::Invalid)
                ),
                "offset {offset}"
            );
        }
        let mut bad = stream.clone();
        for offset in [5, 6] {
            bad.atoms.swap(left + offset, right + offset);
        }
        assert!(matches!(
            run(Realm::restore(&Local, &policy, &checkpoint, &mut bad)),
            Err(SnapshotError::Invalid)
        ));
        let copy = run(Realm::restore(&Local, &policy, &checkpoint, &mut stream)).unwrap();
        let restored = roots.each_ref().map(|h| {
            copy.restored_object(checkpoint.object(h.key()).unwrap())
                .unwrap()
        });
        for (instance, roots) in [(&realm, &roots), (&copy, &restored)] {
            for _ in 0..4 {
                assert!(run(instance.run_next_job()).unwrap());
            }
            assert!(!run(instance.run_next_job()).unwrap());
            for root in roots {
                let id = instance.object_handle(root).unwrap();
                assert!(matches!(
                    instance.promise_result(id),
                    Err(ExecutionError::Exception(thrown)) if thrown.raw() == Value::Number(42.0)
                ));
            }
        }
    }
}

fn replay_steps(init: &str, checks: &[Check<'_>]) {
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let live = Realm::new(&Local, &policy);
            assert_eq!(execute(&live, init), Value::Boolean(true));
            for &check in checks {
                let mut count = 0;
                loop {
                    let mut out = Output::new(encoding);
                    let checkpoint = live.snapshot(&mut out).unwrap();
                    let restored = run(Realm::restore(
                        &Local,
                        &policy,
                        &checkpoint,
                        &mut out.input(),
                    ))
                    .unwrap();
                    let mut copy = Output::new(encoding);
                    let again = restored.snapshot(&mut copy).unwrap();
                    assert_eq!(out.bytes(), copy.bytes());
                    for &resource in Resource::ALL {
                        assert_eq!(
                            checkpoint.budget().used(resource),
                            again.budget().used(resource)
                        );
                    }
                    let more = match check {
                        Check::Script(source) => {
                            for realm in [&live, &restored] {
                                assert_eq!(
                                    execute(realm, source),
                                    Value::Boolean(true),
                                    "{source}"
                                );
                            }
                            false
                        }
                        Check::Jobs => {
                            let ready = run(live.run_next_job()).unwrap();
                            assert_eq!(run(restored.run_next_job()).unwrap(), ready);
                            ready
                        }
                    };
                    let mut original = Output::new(encoding);
                    let mut actual = Output::new(encoding);
                    let first = live.snapshot(&mut original).unwrap();
                    let second = restored.snapshot(&mut actual).unwrap();
                    assert_eq!(original.bytes(), actual.bytes());
                    for &resource in Resource::ALL {
                        assert_eq!(
                            first.budget().used(resource),
                            second.budget().used(resource)
                        );
                    }
                    if !more {
                        break;
                    }
                    count += 1;
                    assert!(count < 64, "unexpected job loop");
                }
            }
        }
    }
}

/// A yielded closure and all aliases share the same body bindings. Injected
/// throws and returns find their original handlers, including a parked finally.
#[test]
fn start_yield_and_completion() {
    replay(
        include_str!("cases/start_yield_and_completion_setup.js"),
        &[
            include_str!("cases/start_yield_and_completion_check.js"),
            include_str!("cases/start_yield_and_completion_check_2.js"),
            include_str!("cases/start_yield_and_completion_check_3.js"),
            include_str!("cases/start_yield_and_completion_check_4.js"),
            include_str!("cases/start_yield_and_completion_check_5.js"),
        ],
    );
}

/// An injected throw crosses a suspended finally between two catches.
/// A queued write to the outer catch must leave the inner closure alone.
#[test]
fn nested_catch_bindings_survive_rethrow() {
    replay_steps(
        include_str!("cases/nested_catch_bindings_survive_rethrow.js"),
        &[
            Check::Script(include_str!(
                "cases/nested_catch_bindings_survive_rethrow_2.js"
            )),
            Check::Script(include_str!(
                "cases/nested_catch_bindings_survive_rethrow_3.js"
            )),
            Check::Script(include_str!(
                "cases/nested_catch_bindings_survive_rethrow_4.js"
            )),
            Check::Jobs,
            Check::Script(include_str!(
                "cases/nested_catch_bindings_survive_rethrow_5.js"
            )),
        ],
    );
}

/// Delegation and a spread list keep their private continuations while an
/// enclosing enumeration holds an independent cursor across a yield.
#[test]
fn delegation_and_private_cursors() {
    replay(
        include_str!("cases/delegation_and_private_cursors_setup.js"),
        &[
            include_str!("cases/delegation_and_private_cursors_check.js"),
            include_str!("cases/delegation_and_private_cursors_check_2.js"),
            include_str!("cases/delegation_and_private_cursors_check_3.js"),
            include_str!("cases/delegation_and_private_cursors_check_4.js"),
        ],
    );
}

/// A suspended constructor and its enclosing method keep distinct argument
/// lists. Capture both callees early and read the constructor prototype late.
#[test]
fn nested_spread_across_construction() {
    replay(
        include_str!("cases/nested_spread_across_construction_setup.js"),
        &[
            include_str!("cases/nested_spread_across_construction_check.js"),
            include_str!("cases/nested_spread_across_construction_check_2.js"),
            include_str!("cases/nested_spread_across_construction_check_3.js"),
        ],
    );
}

/// Object initializers resume with the supplied prototype. Old iterables
/// retain their intrinsic key and arrows retain the original caller's bindings.
#[test]
fn parked_prototype_and_lexical_bindings() {
    replay(
        include_str!("cases/parked_prototype_and_lexical_bindings_setup.js"),
        &[
            include_str!("cases/parked_prototype_and_lexical_bindings_check.js"),
            include_str!("cases/parked_prototype_and_lexical_bindings_check_2.js"),
            include_str!("cases/parked_prototype_and_lexical_bindings_check_3.js"),
        ],
    );
}

/// A parked delegation and the guest share collection cursors. Captured
/// next, late return and edits after a clear survive both snapshot codecs.
#[test]
fn delegated_collection_cursors() {
    replay(
        include_str!("cases/delegated_collection_cursors_setup.js"),
        &[
            include_str!("cases/delegated_collection_cursors_check.js"),
            include_str!("cases/delegated_collection_cursors_check_2.js"),
            include_str!("cases/delegated_collection_cursors_check_3.js"),
            include_str!("cases/delegated_collection_cursors_check_4.js"),
        ],
    );
}

/// The source property key is fixed before the default yields. The target
/// retains its original base and key object, converting the key at the write.
#[test]
fn destructuring_keys_across_yield() {
    replay(
        include_str!("cases/destructuring_keys_across_yield_setup.js"),
        &[
            include_str!("cases/destructuring_keys_across_yield_check.js"),
            include_str!("cases/destructuring_keys_across_yield_check_2.js"),
        ],
    );
}

/// A null destination still allows the iterator and default to run. The
/// failed write skips key conversion and its `TypeError` survives a failed close.
#[test]
fn null_destructuring_destination() {
    replay(
        include_str!("cases/null_destructuring_destination_setup.js"),
        &[include_str!(
            "cases/null_destructuring_destination_check.js"
        )],
    );
}

/// Nested patterns may share an iterator but save separate next methods and
/// done flags. Each close looks up return again and preserves a pending throw.
#[test]
fn nested_destructuring_of_one_iterator() {
    let init = include_str!("cases/nested_destructuring_of_one_iterator_init.js");
    let replace = include_str!("cases/nested_destructuring_of_one_iterator.js");
    for (resume, thrown, trace, wrote) in [
        (
            include_str!("cases/nested_destructuring_of_one_iterator_2.js"),
            "first",
            "12nrR",
            true,
        ),
        (
            include_str!("cases/nested_destructuring_of_one_iterator_3.js"),
            "read",
            "12nr",
            false,
        ),
        (
            include_str!("cases/nested_destructuring_of_one_iterator_4.js"),
            "original",
            "12rR",
            false,
        ),
        (
            include_str!("cases/nested_destructuring_of_one_iterator_5.js"),
            "first",
            "12rR",
            false,
        ),
    ] {
        let check = format!(
            include_str!("cases/nested_destructuring_of_one_iterator_check.js.in"),
            resume = resume,
            thrown = thrown,
            trace = trace,
            wrote = wrote
        );
        replay(init, &[replace, &check]);
    }
}

/// An imported suspended frame retains its live charge and original fuel.
#[test]
fn stricter_limits() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        execute(&realm, include_str!("cases/stricter_limits.js"));
        let mut out = Output::new(Encoding::Fixed);
        let checkpoint = realm.snapshot(&mut out).unwrap();
        assert_eq!(checkpoint.budget().used(Resource::Frames), 2);
        for limit in 0..=2 {
            let mut ceiling = policy.clone();
            ceiling.set(Resource::Frames, Limit::Finite(limit));
            let result = run(Realm::restore(
                &Local,
                &ceiling,
                &checkpoint,
                &mut out.input(),
            ));
            if limit < 2 {
                assert!(matches!(
                    result,
                    Err(SnapshotError::Fault(Fault::Exhausted(Resource::Frames)))
                ));
            } else {
                let restored = result.unwrap();
                let program = run(compile(
                    &Local,
                    include_str!("cases/stricter_limits_2.js"),
                    CompileOptions::default(),
                    &policy,
                ))
                .unwrap();
                assert!(matches!(
                    run(restored.execute(&program)),
                    Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
                ));
            }
        }
        let mut ceiling = policy.clone();
        ceiling.set(
            Resource::Fuel,
            Limit::Finite(checkpoint.budget().used(Resource::Fuel)),
        );
        let restored = run(Realm::restore(
            &Local,
            &ceiling,
            &checkpoint,
            &mut out.input(),
        ))
        .unwrap();
        let program = run(compile(
            &Local,
            include_str!("cases/stricter_limits_3.js"),
            CompileOptions::default(),
            &policy,
        ))
        .unwrap();
        assert!(jillclimb_host::poll(restored.execute(&program)).is_pending());
    }
}

/// A callable, site, window, depth and owner form one activation. A valid
/// individual index cannot substitute for the missing cross-store relation.
#[test]
fn malformed_frames() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let av = execute(&realm, include_str!("cases/malformed_frames.js"));
        let bv = execute(&realm, include_str!("cases/read_b.js"));
        let mut stream = Stream::default();
        let checkpoint = realm.snapshot(&mut stream).unwrap();
        // Version 31 charged a different amount per parked activation.
        stream.reject(
            &policy,
            &checkpoint,
            &[(0, Atom::U32(31))],
            &SnapshotError::Version,
        );
        let a = stream.frame(av);
        let b = stream.frame(bv);
        let brand = stream
            .atoms
            .windows(2)
            .rposition(|w| w == [Atom::U8(40), Atom::U8(1)])
            .unwrap();
        for (at, value) in [
            (brand + 1, Atom::U8(2)),
            (brand + 1, Atom::U8(3)),
            (a, stream.atoms[b]),
            (a, Atom::U32(u32::MAX)),
            (a + 2, Atom::U64(u64::MAX)),
            (a + 3, Atom::U8(255)),
            (a + 4, stream.atoms[b + 4]),
            (a + 4, Atom::U32(u32::MAX)),
            (a + 5, stream.atoms[b]),
            (a + 6, Atom::U32(0)),
            (a + 7, stream.atoms[b + 7]),
            (a + 8, stream.atoms[b + 8]),
            (a + 9, Atom::U32(u32::MAX)),
            (a + 11, Atom::U32(u32::MAX)),
        ] {
            let mut bad = stream.clone();
            bad.atoms[at] = value;
            assert!(
                matches!(
                    run(Realm::restore(&Local, &policy, &checkpoint, &mut bad)),
                    Err(SnapshotError::Invalid)
                ),
                "index {at}"
            );
        }
        // Both changes pass a length-only parent-chain check. The verified
        // instruction must independently require the saved lexical depth.
        assert_ne!(stream.atoms[a + 9], Atom::U32(0));
        let mut bad = stream.clone();
        bad.atoms[a + 7] = bad.atoms[a + 6];
        bad.atoms[a + 9] = Atom::U32(0);
        assert!(matches!(
            run(Realm::restore(&Local, &policy, &checkpoint, &mut bad)),
            Err(SnapshotError::Invalid)
        ));
        let restored = run(Realm::restore(&Local, &policy, &checkpoint, &mut stream)).unwrap();
        assert_eq!(
            execute(&restored, include_str!("cases/malformed_frames_2.js")),
            Value::Boolean(true)
        );
    }
}

/// Private enumeration tokens cannot appear as arguments or public
/// registers, be replaced by ordinary objects, or be shared by frames.
#[test]
fn private_owner_and_slots() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let av = execute(&realm, include_str!("cases/private_owner_and_slots.js"));
        let bv = execute(&realm, include_str!("cases/read_b.js"));
        let mut stream = Stream::default();
        let checkpoint = realm.snapshot(&mut stream).unwrap();
        let a = stream.frame(av);
        let b = stream.frame(bv);
        let objects = |at| {
            stream
                .slots(at)
                .into_iter()
                .filter(|&i| stream.atoms[i] == Atom::U8(6))
                .map(|i| i + 1)
                .collect::<Vec<_>>()
        };
        let left = objects(a);
        let right = objects(b);
        let token = *left.last().unwrap();
        assert_ne!(stream.atoms[token], stream.atoms[left[0]]);
        for (dest, src) in [
            (left[0], token),
            (left[1], token),
            (token, left[0]),
            (token, *right.last().unwrap()),
            (*right.last().unwrap(), right[0]),
        ] {
            let mut bad = stream.clone();
            bad.atoms[dest] = stream.atoms[src];
            assert!(matches!(
                run(Realm::restore(&Local, &policy, &checkpoint, &mut bad)),
                Err(SnapshotError::Invalid)
            ));
        }
        // Both bases are valid calls of the same function, but the
        // captured locals of two activations must remain distinct.
        let mut bad = stream.clone();
        bad.atoms[a + 6..a + 10].copy_from_slice(&stream.atoms[b + 6..b + 10]);
        assert!(matches!(
            run(Realm::restore(&Local, &policy, &checkpoint, &mut bad)),
            Err(SnapshotError::Invalid)
        ));
        let restored = run(Realm::restore(&Local, &policy, &checkpoint, &mut stream)).unwrap();
        assert_eq!(
            execute(
                &restored,
                include_str!("cases/private_owner_and_slots_2.js")
            ),
            Value::Boolean(true)
        );
    }
}

/// Private saved references must use the name and a canonical scope
/// index. They cannot redirect a resumed assignment to a different name.
#[test]
fn saved_name_reference() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let owner = execute(&realm, include_str!("cases/saved_name_reference.js"));
        let Value::String(y) = execute(&realm, include_str!("cases/saved_name_reference_2.js"))
        else {
            panic!("expected name")
        };
        let mut stream = Stream::default();
        let checkpoint = realm.snapshot(&mut stream).unwrap();
        let slots = stream.slots(stream.frame(owner));
        let name = *slots.last().unwrap();
        let base = slots[slots.len() - 2];
        assert_eq!(stream.atoms[name], Atom::U8(5));
        assert_eq!(stream.atoms[base], Atom::U8(4));
        for (at, word) in [
            (name + 1, Atom::U32(y.index())),
            (base + 1, Atom::U64((-0.0_f64).to_bits())),
            (base + 1, Atom::U64(0.5_f64.to_bits())),
            (base + 1, Atom::U64(4_294_967_296.0_f64.to_bits())),
            (base + 1, Atom::U64(f64::NAN.to_bits())),
            (base + 1, Atom::U64(f64::INFINITY.to_bits())),
            (base + 1, Atom::U64(f64::from(u32::MAX).to_bits())),
        ] {
            let mut bad = stream.clone();
            bad.atoms[at] = word;
            assert!(matches!(
                run(Realm::restore(&Local, &policy, &checkpoint, &mut bad)),
                Err(SnapshotError::Invalid)
            ));
        }
        let restored = run(Realm::restore(&Local, &policy, &checkpoint, &mut stream)).unwrap();
        assert_eq!(
            execute(&restored, include_str!("cases/saved_name_reference_3.js")),
            Value::Boolean(true)
        );
    }
}

/// Import must reject a parked brand with no saved table, even at zero frames.
#[test]
fn missing_frame_at_zero_usage() {
    let policy = Policy::permissive();
    let realm = Realm::new(&Local, &policy);
    execute(&realm, include_str!("cases/missing_frame_at_zero_usage.js"));
    let mut stream = Stream::default();
    let checkpoint = realm.snapshot(&mut stream).unwrap();
    assert_eq!(checkpoint.budget().used(Resource::Frames), 0);
    let brand = stream
        .atoms
        .windows(2)
        .rposition(|w| w == [Atom::U8(40), Atom::U8(2)])
        .unwrap();
    stream.atoms[brand + 1] = Atom::U8(0);
    assert!(matches!(
        run(Realm::restore(&Local, &policy, &checkpoint, &mut stream)),
        Err(SnapshotError::Invalid)
    ));
}

/// A static method collision leaves the captured class binding uninitialized.
/// A static field collision happens after binding and preserves the usable class.
#[test]
fn suspended_class_keys() {
    replay(
        include_str!("cases/suspended_class_keys_setup.raw.js"),
        &[
            include_str!("cases/suspended_class_keys_check.js"),
            include_str!("cases/suspended_class_keys_check_2.js"),
            include_str!("cases/suspended_class_keys_check_3.js"),
        ],
    );
}

/// Eval in a class key captures private names before the class binding
/// initializes. Restore must also preserve the generator's argument aliases.
#[test]
fn suspended_private_eval_keys() {
    let setup = include_str!("cases/suspended_private_eval_keys_setup.js");
    for mode in [
        include_str!("cases/suspended_private_eval_keys.js"),
        include_str!("cases/suspended_private_eval_keys_2.js"),
    ] {
        replay(
            &[mode, setup].concat(),
            &[
                include_str!("cases/suspended_private_eval_keys_check.js"),
                include_str!("cases/suspended_private_eval_keys_check_2.js"),
                include_str!("cases/suspended_private_eval_keys_check_3.js"),
            ],
        );
    }
}

/// A derived generator method retains its home, private name and receiver
/// when both a default parameter and a yielded closure refer to them.
#[test]
fn suspended_method_and_receiver() {
    replay(
        include_str!("cases/suspended_method_and_receiver_setup.js"),
        &[
            include_str!("cases/suspended_method_and_receiver_check.js"),
            include_str!("cases/suspended_method_and_receiver_check_2.js"),
            include_str!("cases/suspended_method_and_receiver_check_3.js"),
        ],
    );
}

/// Queued reactions may resume the same parked frame in order. Job and
/// frame counts remain independent across idle checkpoints.
#[test]
fn queued_generator_resumes() {
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let live = Realm::new(&Local, &policy);
            execute(&live, include_str!("cases/queued_generator_resumes.js"));
            for (remaining, observe) in [
                (2, include_str!("cases/queued_generator_resumes_2.js")),
                (1, include_str!("cases/queued_generator_resumes_3.js")),
            ] {
                let mut out = Output::new(encoding);
                let checkpoint = live.snapshot(&mut out).unwrap();
                assert_eq!(checkpoint.budget().used(Resource::Jobs), remaining);
                assert_eq!(checkpoint.budget().used(Resource::Frames), 1);
                let restored = run(Realm::restore(
                    &Local,
                    &policy,
                    &checkpoint,
                    &mut out.input(),
                ))
                .unwrap();
                for realm in [&live, &restored] {
                    assert!(run(realm.run_next_job()).unwrap());
                    assert_eq!(execute(realm, observe), Value::Boolean(true));
                }
                let mut first = Output::new(encoding);
                let mut second = Output::new(encoding);
                let a = live.snapshot(&mut first).unwrap();
                let b = restored.snapshot(&mut second).unwrap();
                assert_eq!(first.bytes(), second.bytes());
                for &resource in Resource::ALL {
                    assert_eq!(a.budget().used(resource), b.budget().used(resource));
                }
                assert_eq!(a.budget().used(Resource::Frames), remaining - 1);
                assert_eq!(a.budget().used(Resource::Jobs), remaining - 1);
            }
        }
    }
}

/// A parked chain of `yield*` delegates can point back to its outer generator.
/// Restore, exception propagation and destruction must keep guest depth off the native stack.
#[test]
fn deep_delegation_unwinds_after_restore() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            replay(
                include_str!("cases/deep_delegation_unwinds_after_restore_setup.js"),
                &[include_str!(
                    "cases/deep_delegation_unwinds_after_restore_check.js"
                )],
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A suspended compound assignment retains its already converted key.
/// Proxy traps and a restored class field distinguish same-description symbols.
#[test]
fn resolved_symbol_key_survives_restore() {
    replay(
        include_str!("cases/resolved_symbol_key_survives_restore_setup.js"),
        &[
            include_str!("cases/resolved_symbol_key_survives_restore_check.js"),
            include_str!("cases/resolved_symbol_key_survives_restore_check_2.js"),
        ],
    );
}

/// Both assignments retain the same receiver across await. Only += calls
/// `GetValue` and fixes the property key before another job changes it.
#[test]
fn awaiting_writes_share_a_mutable_key() {
    replay_steps(
        include_str!("cases/awaiting_writes_share_a_mutable_key.js"),
        &[
            Check::Jobs,
            Check::Script(include_str!(
                "cases/awaiting_writes_share_a_mutable_key_2.js"
            )),
        ],
    );
}

/// A rejected await preserves its reason. On fulfillment `PutValue` rejects
/// a null base before converting the key. Neither path runs a guest hook.
#[test]
fn awaiting_write_to_null_skips_key_conversion() {
    replay_steps(
        include_str!("cases/awaiting_write_to_null_skips_key_conversion.js"),
        &[
            Check::Jobs,
            Check::Script(include_str!(
                "cases/awaiting_write_to_null_skips_key_conversion_2.js"
            )),
        ],
    );
}

/// A saved index belongs to one invocation and its exact formal parameter.
/// Equal values do not authorize swapping cells or reattaching a deleted index.
#[test]
fn malformed_arguments() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        execute(&realm, include_str!("cases/malformed_arguments.js"));
        let mut stream = Stream::default();
        let checkpoint = realm.snapshot(&mut stream).unwrap();
        let cells: Vec<_> = stream.atoms.windows(5).enumerate().filter_map(|(at, row)| {
            matches!(row, [Atom::U8(6 | 11), Atom::U32(_), Atom::U32(_), Atom::U8(4), Atom::U64(bits)] if *bits == 17_f64.to_bits()).then_some(at)
        }).collect();
        let &[a, other, b, _] = cells.as_slice() else {
            panic!("expected four cells")
        };
        assert_eq!(stream.atoms[a + 2], stream.atoms[other + 2]);
        assert_ne!(stream.atoms[a + 2], stream.atoms[b + 2]);
        let deleted = *cells
            .iter()
            .find(|&&at| stream.atoms[at] == Atom::U8(6))
            .unwrap();
        let bindings: Vec<_> = stream.atoms.windows(4).enumerate().filter_map(|(at, row)| {
            matches!(row, [Atom::U8(6), scope, Atom::U32(_), Atom::U32(_)] if *scope == stream.atoms[b+2]).then_some(at + 3)
        }).collect();
        let &[x, y] = bindings.as_slice() else {
            panic!("expected two mappings")
        };

        for (at, field) in [
            (deleted, Atom::U8(11)),            // absent descriptor
            (a + 1, stream.atoms[b + 1]),       // forward link
            (b + 1, stream.atoms[deleted + 1]), // unrelated owner
            (a + 2, Atom::U32(0)),              // global scope
            (b + 2, stream.atoms[a + 2]),       // wrong invocation
            (b + 4, Atom::U64(0)),              // descriptor/value disagreement
            (x, stream.atoms[y]),               // duplicate binding
            (y, stream.atoms[b + 1]),           // property used as a cell
        ] {
            let mut bad = stream.clone();
            bad.atoms[at] = field;
            let result = run(Realm::restore(&Local, &policy, &checkpoint, &mut bad));
            if at == y {
                assert!(matches!(
                    result,
                    Err(SnapshotError::Record(SnapshotRecordError::Reference))
                ));
            } else {
                assert!(
                    matches!(result, Err(SnapshotError::Invalid)),
                    "field {at} got {:?}",
                    result.err()
                );
            }
        }
        let mut swapped = stream.clone();
        swapped.atoms.swap(x, y);
        assert!(matches!(
            run(Realm::restore(&Local, &policy, &checkpoint, &mut swapped)),
            Err(SnapshotError::Invalid)
        ));

        let restored = run(Realm::restore(&Local, &policy, &checkpoint, &mut stream)).unwrap();
        assert_eq!(
            execute(&restored, include_str!("cases/malformed_arguments_2.js")),
            Value::Boolean(true)
        );
    }
}

/// Unmapped arguments must retain their own permanent poison accessor.
/// Two equal callable handles cannot replace the intrinsic thrower.
#[test]
fn malformed_unmapped_callee() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let Value::Object(f) = execute(&realm, include_str!("cases/malformed_unmapped_callee.js"))
    else {
        panic!()
    };
    let Value::Object(args) = execute(&realm, include_str!("cases/read_args.js")) else {
        panic!()
    };
    let mut stream = Stream::default();
    let checkpoint = realm.snapshot(&mut stream).unwrap();
    let at = stream
        .atoms
        .windows(12)
        .position(|w| {
            matches!(w, [
        Atom::U8(5), Atom::U32(id), Atom::U8(5), Atom::U32(_),
        Atom::U8(1), Atom::U8(0), Atom::U8(0), Atom::U8(1),
        Atom::U8(1), Atom::U32(get), Atom::U8(1), Atom::U32(set),
    ] if *id==args.index() && get==set)
        })
        .unwrap();
    for offset in [5, 6, 9] {
        let mut bad = stream.clone();
        if offset == 9 {
            bad.atoms[at + 9] = Atom::U32(f.index());
            bad.atoms[at + 11] = Atom::U32(f.index());
        } else {
            bad.atoms[at + offset] = Atom::U8(1);
        }
        assert!(matches!(
            run(Realm::restore(&Local, &policy, &checkpoint, &mut bad)),
            Err(SnapshotError::Invalid)
        ));
    }
    let copy = run(Realm::restore(&Local, &policy, &checkpoint, &mut stream)).unwrap();
    assert_eq!(
        execute(&copy, include_str!("cases/malformed_unmapped_callee_2.js")),
        Value::Boolean(true)
    );
}

/// An omitted rightmost duplicate never aliases an earlier argument. Deleting or
/// redefining an index detaches it permanently, even across another restore.
#[test]
fn argument_aliases_survive_restore() {
    replay(
        include_str!("cases/argument_aliases_survive_restore_setup.js"),
        &[
            include_str!("cases/argument_aliases_survive_restore_check.js"),
            include_str!("cases/argument_aliases_survive_restore_check_2.js"),
            include_str!("cases/argument_aliases_survive_restore_check_3.js"),
        ],
    );
}

/// Neither the heap state nor the frame tag can turn an async generator
/// into a synchronous one. The retained instruction fixes that role.
#[test]
fn forged_generator_role() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        execute(&realm, include_str!("cases/forged_generator_role.js"));
        let mut stream = Stream::default();
        let checkpoint = realm.snapshot(&mut stream).unwrap();
        let frames = stream.frames(1);
        assert_eq!(frames.len(), 1);
        let slot = stream
            .atoms
            .windows(2)
            .rposition(|w| w == [Atom::U8(41), Atom::U8(0)])
            .unwrap();
        for (brand, state, role) in [(40, 0, 0), (41, 0, 0), (41, 1, 1), (41, 2, 1), (41, 5, 1)] {
            let mut bad = stream.clone();
            bad.atoms[slot] = Atom::U8(brand);
            bad.atoms[slot + 1] = Atom::U8(state);
            bad.atoms[frames[0] + 3] = Atom::U8(role);
            assert!(matches!(
                run(Realm::restore(&Local, &policy, &checkpoint, &mut bad)),
                Err(SnapshotError::Invalid)
            ));
        }
        let restored = run(Realm::restore(&Local, &policy, &checkpoint, &mut stream)).unwrap();
        execute(&restored, include_str!("cases/forged_generator_role_2.js"));
        assert!(run(restored.run_next_job()).unwrap());
        assert!(run(restored.run_next_job()).unwrap());
        assert!(!run(restored.run_next_job()).unwrap());
        assert_eq!(
            execute(&restored, include_str!("cases/read_result.js")),
            Value::Number(42.0)
        );
    }
}

/// Dormant async arrows may await their own result. Other operations
/// sharing the same source must still resume independently, in order.
#[test]
fn await_aliases_and_dormant_self_reference() {
    replay_steps(
        include_str!("cases/await_aliases_and_dormant_self_reference.js"),
        &[
            Check::Jobs,
            Check::Script(include_str!(
                "cases/await_aliases_and_dormant_self_reference_2.js"
            )),
            Check::Jobs,
            Check::Script(include_str!(
                "cases/await_aliases_and_dormant_self_reference_3.js"
            )),
        ],
    );
}

/// Each private pair belongs to one reaction, both while dormant and
/// when ready. No guest reference, including a typed target, can name it.
#[test]
fn await_handlers_are_private_and_paired() {
    use Atom::{U8, U32};
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let Value::Object(f) = execute(
            &realm,
            include_str!("cases/await_handlers_are_private_and_paired.js"),
        ) else {
            panic!("missing guest handler")
        };
        let function = U32(f.index());
        for ready in [false, true] {
            if ready {
                execute(
                    &realm,
                    include_str!("cases/await_handlers_are_private_and_paired_2.js"),
                );
            }
            let mut stream = Stream::default();
            let checkpoint = realm.snapshot(&mut stream).unwrap();
            let reactions: Vec<_> = stream
                .atoms
                .windows(5)
                .enumerate()
                .filter_map(|(at, w)| match w {
                    [U8(1), U32(a), U8(1), U32(b), U8(0)] if a < b => Some(at),
                    _ => None,
                })
                .collect();
            let [first, second] = reactions.as_slice() else {
                panic!("unexpected pairs {reactions:?}")
            };
            let owner = stream.atoms[first + 1];
            let peer = stream.atoms[first + 3];
            let reference = SnapshotError::Record(SnapshotRecordError::Reference);
            let reject =
                |edits: &[(usize, Atom)]| stream.reject(&policy, &checkpoint, edits, &reference);
            // Without a result capability neither handler may be omitted.
            for handler in [*first, first + 2] {
                let mut missing = stream.clone();
                missing.atoms.remove(handler + 1);
                missing.reject(&policy, &checkpoint, &[(handler, U8(0))], &reference);
            }
            reject(&[(first + 1, peer), (first + 3, owner)]);
            reject(&[(second + 3, peer)]);
            reject(&[(second + 1, owner), (second + 3, peer)]);
            reject(&[(first + 1, function), (first + 3, function)]);
            let invalid = SnapshotError::Invalid;
            for (target, expected) in [
                (stream.unique(&[U8(13), function, U32(0)]) + 1, &invalid),
                (
                    stream.unique(&[U8(82), U8(1), U8(1), function]) + 3,
                    &reference,
                ),
                (stream.unique(&[U8(53), U8(6), function]) + 2, &invalid),
                (stream.unique(&[U8(54), function]) + 1, &invalid),
                (
                    stream.unique(&[U8(1), function, U8(0), U8(1)]) + 1,
                    &reference,
                ),
            ] {
                for hidden in [owner, peer] {
                    stream.reject(&policy, &checkpoint, &[(target, hidden)], expected);
                }
            }
            let resumed = run(Realm::restore(&Local, &policy, &checkpoint, &mut stream)).unwrap();
            if !ready {
                execute(
                    &resumed,
                    include_str!("cases/await_handlers_are_private_and_paired_2.js"),
                );
            }
            for _ in 0..3 {
                assert!(run(resumed.run_next_job()).unwrap());
            }
            assert!(!run(resumed.run_next_job()).unwrap());
            assert_eq!(
                execute(
                    &resumed,
                    include_str!("cases/await_handlers_are_private_and_paired_3.js")
                ),
                Value::Boolean(true)
            );
        }
    }
}

/// Requests keep their issuance order and own distinct unused promise
/// results, even across generator queues and a suspended async function.
#[test]
fn queued_results_have_one_owner() {
    use Atom::{U8, U32};
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let Value::Object(marker) = execute(
            &realm,
            include_str!("cases/queued_results_have_one_owner.js"),
        ) else {
            panic!("missing marker")
        };
        let mut results = Vec::new();
        for name in ["a", "b", "c", "d"] {
            let Value::Object(result) = execute(&realm, name) else {
                panic!("missing {name}")
            };
            results.push(U32(result.index()));
        }
        let mut stream = Stream::default();
        let checkpoint = realm.snapshot(&mut stream).unwrap();
        assert_eq!(checkpoint.budget().used(Resource::Jobs), 4);
        let requests: Vec<_> = stream
            .atoms
            .windows(5)
            .enumerate()
            .filter_map(|(at, w)| {
                matches!(w, [U8(0|1), U8(6), U32(id), U32(_), U32(_)] if *id == marker.index())
                    .then_some(at)
            })
            .collect();
        let [a, c, b] = requests.as_slice() else {
            panic!("unexpected requests {requests:?}")
        };
        let reference = SnapshotError::Record(SnapshotRecordError::Reference);
        let reject =
            |edits: &[(usize, Atom)]| stream.reject(&policy, &checkpoint, edits, &reference);
        reject(&[(a + 2, results[0])]);
        reject(&[(a + 1, U8(8)), (a + 2, U32(u32::MAX))]);
        reject(&[(b + 3, stream.atoms[a + 3]), (b + 4, stream.atoms[a + 4])]);
        reject(&[
            (a + 3, stream.atoms[c + 3]),
            (a + 4, stream.atoms[c + 4]),
            (c + 3, stream.atoms[a + 3]),
            (c + 4, stream.atoms[a + 4]),
        ]);
        for other in [results[1], results[2], results[3]] {
            let resolve = stream.unique(&[U8(15), U8(0), other, U32(0)]) + 2;
            let rejected = stream.unique(&[U8(15), U8(1), other, U32(0)]) + 2;
            reject(&[(resolve, results[0]), (rejected, results[0])]);
            reject(&[(resolve + 1, U32(1)), (rejected + 1, U32(1))]);
        }
        let mut ceiling = policy.clone();
        ceiling.set(Resource::Jobs, Limit::Finite(3));
        assert!(matches!(
            run(Realm::restore(
                &Local,
                &ceiling,
                &checkpoint,
                &mut stream.clone()
            )),
            Err(SnapshotError::Fault(Fault::Exhausted(Resource::Jobs)))
        ));
        ceiling.set(Resource::Jobs, Limit::Finite(4));
        let resumed = run(Realm::restore(&Local, &ceiling, &checkpoint, &mut stream)).unwrap();
        let program = run(compile(
            &Local,
            include_str!("cases/queued_results_have_one_owner_2.js"),
            CompileOptions::default(),
            &policy,
        ))
        .unwrap();
        assert!(matches!(
            run(resumed.execute(&program)),
            Err(ExecutionError::Fault(Fault::Exhausted(Resource::Jobs)))
        ));
    }
}

/// Waiting next, return and throw requests preserve order and object
/// identity across every idle cut, including return after completion.
#[test]
fn executing_and_draining_requests() {
    replay_steps(
        include_str!("cases/executing_and_draining_requests.js"),
        &[
            Check::Script(include_str!("cases/executing_and_draining_requests_2.js")),
            Check::Jobs,
            Check::Script(include_str!("cases/executing_and_draining_requests_3.js")),
            Check::Script(include_str!("cases/executing_and_draining_requests_4.js")),
            Check::Jobs,
            Check::Script(include_str!("cases/executing_and_draining_requests_5.js")),
        ],
    );
}

/// A parked assignment retains the with environment and its original value.
/// Mask changes affect fresh lookups. Strict writes recheck property existence.
#[test]
fn suspended_with_references() {
    replay(
        include_str!("cases/suspended_with_references_setup.js"),
        &[
            include_str!("cases/suspended_with_references_check.js"),
            include_str!("cases/suspended_with_references_check_2.js"),
        ],
    );
}

/// A sloppy for-in initializer captures its reference before yield. The
/// first iteration then resolves the same name again (ECMA-262 B.3.5).
#[test]
fn parked_with_initializer_rechecks_only_the_iteration() {
    replay(
        include_str!("cases/parked_with_initializer_rechecks_only_the_iteration_setup.raw.js"),
        &[
            include_str!("cases/parked_with_initializer_rechecks_only_the_iteration_check.js"),
            include_str!("cases/parked_with_initializer_rechecks_only_the_iteration_check_2.js"),
        ],
    );
}

/// Both parked completions refer to the same private receiver. Restoring
/// between resumes must preserve the iterator position, `RegExp` index and
/// constructor links while distinguishing a pending throw from a return.
#[test]
fn parked_completions_share_live_heap_links() {
    replay(
        include_str!("cases/parked_completions_share_live_heap_links_setup.js"),
        &[
            include_str!("cases/parked_completions_share_live_heap_links_check.js"),
            include_str!("cases/parked_completions_share_live_heap_links_check_2.js"),
        ],
    );
}

/// A captured array-like source and its argument must agree even if
/// both handles are individually valid and predate the result promise.
#[test]
fn suspended_factory_matches_its_argument() {
    use Atom::{U8, U32, U64};
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let Value::Object(source) = execute(
            &realm,
            include_str!("cases/suspended_factory_matches_its_argument.js"),
        ) else {
            panic!("missing source")
        };
        let Value::Object(other) = execute(
            &realm,
            include_str!("cases/suspended_factory_matches_its_argument_2.js"),
        ) else {
            panic!("missing alternative")
        };
        let mut stream = Stream::default();
        let checkpoint = realm.snapshot(&mut stream).unwrap();
        let source = U32(source.index());
        // Copy index and phase, captured source and length, then argument.
        let point = stream.unique(&[U64(0), U8(0), U8(6), source, U64(2), U8(6), source]);
        for at in [point + 3, point + 6] {
            stream.reject(
                &policy,
                &checkpoint,
                &[(at, U32(other.index()))],
                &SnapshotError::Invalid,
            );
        }
        let copy = run(Realm::restore(&Local, &policy, &checkpoint, &mut stream)).unwrap();
        for _ in 0..3 {
            assert!(run(copy.run_next_job()).unwrap());
        }
        assert!(!run(copy.run_next_job()).unwrap());
        assert_eq!(
            execute(
                &copy,
                include_str!("cases/suspended_factory_matches_its_argument_3.js")
            ),
            Value::Boolean(true)
        );
    }
}
