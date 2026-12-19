//! Restore idle realms with two independent encodings of guest state.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::convert::Infallible;
use std::error::Error;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicUsize, Ordering};

use jillclimb::{
    Atom, Budget, Cancellation, Checkpoint, CompileOptions, ExecutionError, Fault, Limit, Policy,
    Realm, Resource, SnapshotError, SnapshotReader, SnapshotRecordError, SnapshotWriter, Stop,
    Value, ValueHandle, compile,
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

// Recover live handles from guest bindings rather than reusing slots from
// the old instance. Inspection must not affect the snapshot or its budget.
fn binding(realm: &Realm<'_, Local>, key: &str) -> ValueHandle {
    let mut result = None;
    realm
        .inspect_bindings(|name, _, value| {
            if name.iter().copied().eq(key.encode_utf16()) {
                result = value;
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        })
        .unwrap();
    result.unwrap()
}

/// Both formats resume with the original spent fuel and enforce tighter
/// ceilings. The new host and the protected checkpoint come from the caller.
#[test]
fn snapshots_resume_in_isolation() {
    let policy = Policy::default();
    let program = run(compile(
        &Local,
        include_str!("round_trip_cases/snapshots_resume_in_isolation.js"),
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

/// Dropping earlier slots preserves mapped parameters, byte views, iterator
/// positions and interned integers across a collection and a second save.
#[test]
fn compacted_stores_resume_identically() {
    let policy = Policy::default();
    let script = |text| run(compile(&Local, text, CompileOptions::default(), &policy)).unwrap();
    let setup = script(include_str!("round_trip_cases/compacted_stores_setup.js"));
    let step = script(include_str!("round_trip_cases/compacted_stores_step.js"));
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let original = Realm::new(&Local, &policy);
        run(original.execute(&setup)).unwrap();
        let fuel = original.used(Resource::Fuel).unwrap();
        let mut output = Output::new(encoding);
        let checkpoint = original.snapshot(&mut output).unwrap();
        assert_eq!(checkpoint.budget().used(Resource::Fuel), fuel);
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        let [a, b] = [&original, &restored].map(|instance| {
            assert_eq!(run(instance.execute(&step)).unwrap(), Value::Boolean(true));
            let mut output = Output::new(encoding);
            let checkpoint = instance.snapshot(&mut output).unwrap();
            (checkpoint, output)
        });
        assert_eq!(a.1.bytes(), b.1.bytes());
        for &resource in Resource::ALL {
            assert_eq!(a.0.budget().used(resource), b.0.budget().used(resource));
        }
    }
}

/// A weak key reached through another weak map keeps its value. A cycle
/// reachable only through the keys must release its backing bytes.
#[test]
fn weak_tables_trace_only_reachable_keys() {
    let policy = Policy::default();
    let script = |text| run(compile(&Local, text, CompileOptions::default(), &policy)).unwrap();
    let setup = script(include_str!("round_trip_cases/weak_tables_setup.js"));
    let check = script(include_str!("round_trip_cases/weak_tables_check.js"));
    let realm = Realm::new(&Local, &policy);
    run(realm.execute(&setup)).unwrap();
    let before = realm.used(Resource::MemoryBytes).unwrap();
    let mut output = Output::new(Encoding::Fixed);
    let checkpoint = realm.snapshot(&mut output).unwrap();
    assert!(before >= checkpoint.budget().used(Resource::MemoryBytes) + 65536);
    let restored = run(Realm::restore(
        &Local,
        &policy,
        &checkpoint,
        &mut output.input(),
    ))
    .unwrap();
    for instance in [&realm, &restored] {
        assert_eq!(run(instance.execute(&check)).unwrap(), Value::Boolean(true));
    }
}

/// Interleaved generated suffixes do not alias their copied prefixes. Both
/// codecs restore the original property keys, characters and spent fuel.
#[test]
fn interleaved_strings() {
    let initial = include_str!("round_trip_cases/interleaved_strings.js");
    let more = include_str!("round_trip_cases/interleaved_strings_2.js");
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
    let source = include_str!("round_trip_cases/append_to_an_interior_string_view.js");
    let resume = include_str!("round_trip_cases/append_to_an_interior_string_view_resume.js");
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
    let initial = include_str!("round_trip_cases/shared_strings.js");
    let more = include_str!("round_trip_cases/shared_strings_2.js");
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
        include_str!("round_trip_cases/initialized_heap.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        let ValueHandle::String(id) = run(realm.execute_value(&program)).unwrap() else {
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
        let saved = realm.retain(ValueHandle::String(id)).unwrap();
        let checkpoint = realm.snapshot(&mut data).unwrap();
        let host = Local;
        let restored = run(Realm::restore(
            &host,
            &policy,
            &checkpoint,
            &mut data.input(),
        ))
        .unwrap();
        let copy = restored
            .restored_value(checkpoint.object(realm.root_key(&saved).unwrap()).unwrap())
            .unwrap();
        for (instance, held) in [(&realm, &saved), (&restored, &copy)] {
            let ValueHandle::String(local) = run(instance.execute_value(&program)).unwrap() else {
                panic!("missing string")
            };
            assert_eq!(
                ValueHandle::String(local),
                instance.value_handle(held).unwrap()
            );
            instance
                .with_string(local, |units| {
                    assert_eq!(units, [0xd800, 116, 101, 115, 116])
                })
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
        include_str!("round_trip_cases/restore_on_small_stack.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let realm = Realm::new(&Local, &policy);
    let ValueHandle::String(id) = run(realm.execute_value(&program)).unwrap() else {
        panic!("expected string");
    };
    let held = realm.retain(ValueHandle::String(id)).unwrap();
    let token = realm.root_key(&held).unwrap();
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
            let ValueHandle::String(local) = binding(&restored, "label") else {
                panic!("missing label")
            };
            let copy = restored
                .restored_value(checkpoint.object(token).unwrap())
                .unwrap();
            assert_eq!(
                ValueHandle::String(local),
                restored.value_handle(&copy).unwrap()
            );
            restored
                .with_string(local, |units| {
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
    let setup = compile_script(include_str!(
        "round_trip_cases/aliases_survive_in_isolation.js"
    ));
    let step = compile_script(include_str!(
        "round_trip_cases/aliases_survive_in_isolation_2.js"
    ));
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
    let setup = script(include_str!(
        "round_trip_cases/refilled_indices_survive_two_snapshots.js"
    ));
    let refill = script(include_str!(
        "round_trip_cases/refilled_indices_survive_two_snapshots_2.js"
    ));
    let verify = script(include_str!(
        "round_trip_cases/refilled_indices_survive_two_snapshots_3.js"
    ));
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
        include_str!("round_trip_cases/promise_reactions.js"),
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
        include_str!("round_trip_cases/background_promise_between_turns.js"),
        include_str!("round_trip_cases/background_promise_between_turns_2.js"),
        include_str!("round_trip_cases/background_promise_between_turns_3.js"),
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
            include_str!("round_trip_cases/closure_jobs_across_programs.js"),
        );
        execute(
            &original,
            include_str!("round_trip_cases/closure_jobs_across_programs_2.js"),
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
            assert_eq!(
                execute(
                    realm,
                    include_str!("round_trip_cases/closure_jobs_across_programs_3.js")
                ),
                Value::Boolean(true)
            );
            assert!(run(realm.run_next_job()).unwrap());
            assert!(run(realm.run_next_job()).unwrap());
            assert!(!run(realm.run_next_job()).unwrap());
            assert_eq!(
                execute(realm, include_str!("round_trip_cases/read_trace.js")),
                Value::Number(41.0)
            );
            assert_eq!(
                execute(
                    realm,
                    include_str!("round_trip_cases/closure_jobs_across_programs_4.js")
                ),
                Value::Number(42.0)
            );
            assert_eq!(
                execute(
                    realm,
                    include_str!("round_trip_cases/closure_jobs_across_programs_5.js")
                ),
                Value::Number(43.0)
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

/// All three links of a closure must resolve. An invalid scope,
/// function or program is terminal before any restored code can run.
#[test]
fn invalid_closure_references() {
    let policy = Policy::permissive();
    let original = Realm::new(&Local, &policy);
    let program = run(compile(
        &Local,
        include_str!("round_trip_cases/invalid_closure_references.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let Some(id) = run(original.execute_owned_object(&program)).unwrap() else {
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
    let local = valid
        .restored_object(checkpoint.object(id.key()).unwrap())
        .unwrap();
    assert_eq!(
        run(valid.call(
            valid.object_handle(&local).unwrap(),
            ValueHandle::Undefined,
            &[ValueHandle::Number(2.0)]
        ))
        .unwrap()
        .raw(),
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
        include_str!("round_trip_cases/module_captures.js"),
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
        include_str!("round_trip_cases/module_captures_2.js"),
        options,
        &policy,
    ))
    .unwrap();
    let next = run(compile(
        &Local,
        include_str!("round_trip_cases/module_captures_3.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let read = run(compile(
        &Local,
        include_str!("round_trip_cases/module_captures_4.js"),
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
    let setup = compile_script(include_str!("round_trip_cases/bigint_references.js"));
    let step = compile_script(include_str!("round_trip_cases/bigint_references_2.js"));
    let settled = compile_script(include_str!("round_trip_cases/bigint_references_3.js"));
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let original = Realm::new(&Local, &policy);
        let ValueHandle::BigInt(id) = run(original.execute_value(&setup)).unwrap() else {
            panic!("expected integer")
        };
        let held = original.retain(ValueHandle::BigInt(id)).unwrap();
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
        let copy = restored
            .restored_value(
                checkpoint
                    .object(original.root_key(&held).unwrap())
                    .unwrap(),
            )
            .unwrap();
        for (instance, held) in [(&original, &held), (&restored, &copy)] {
            let ValueHandle::BigInt(local) = binding(instance, "n") else {
                panic!("missing integer")
            };
            assert_eq!(
                ValueHandle::BigInt(local),
                instance.value_handle(held).unwrap()
            );
            instance
                .with_bigint(local, |negative, limbs| {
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
        include_str!("round_trip_cases/invalid_bigint_references.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let realm = Realm::new(&Local, &policy);
    let Value::BigInt(_) = run(realm.execute(&program)).unwrap() else {
        panic!("expected integer")
    };
    let mut output = Output::new(Encoding::Fixed);
    let checkpoint = realm.snapshot(&mut output).unwrap();
    let read = run(compile(
        &Local,
        include_str!("round_trip_cases/read_n.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let ValueHandle::BigInt(id) = run(realm.execute_value(&read)).unwrap() else {
        panic!("missing integer")
    };
    let mut input = output.input();
    let mut data = Vec::new();
    while let Some(atom) = input.read().unwrap() {
        data.push(atom);
    }
    let mut count = 0;
    for (at, pair) in data.windows(2).enumerate() {
        // Value tag 8 occurs in the property, binding and Promise result.
        if pair != [Atom::U8(8), Atom::U32(id.id().index())] {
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
    let ValueHandle::BigInt(local) = binding(&restored, "n") else {
        panic!("missing integer")
    };
    assert_eq!(
        ValueHandle::BigInt(local),
        run(restored.execute_value(&read)).unwrap()
    );
    restored
        .with_bigint(local, |negative, words| {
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
        include_str!("round_trip_cases/restored_function_scope.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let Some(callee) = run(original.execute_owned_object(&program)).unwrap() else {
        panic!("expected function");
    };
    let Some(arrow) = run(original.call(
        original.object_handle(&callee).unwrap(),
        ValueHandle::Undefined,
        &[],
    ))
    .unwrap()
    .object() else {
        panic!("expected arrow");
    };
    let arrow = original.retain_object(arrow).unwrap();
    let mut output = Output::new(Encoding::Fixed);
    let checkpoint = original.snapshot(&mut output).unwrap();
    let callee_id = original.object_handle(&callee).unwrap().id();
    let arrow_id = original.object_handle(&arrow).unwrap().id();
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
            if *parent != 0 && *id == callee_id.index())
            .then_some(index)
        });
    let scope = positions.next().unwrap();
    assert!(positions.next().is_none());
    for (offset, replacement) in [
        (1, &[Atom::U32(0)][..]),
        (2, &[Atom::U32(arrow_id.index())][..]),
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
    let callee = copy
        .restored_object(checkpoint.object(callee.key()).unwrap())
        .unwrap();
    let arrow = copy
        .restored_object(checkpoint.object(arrow.key()).unwrap())
        .unwrap();
    assert_eq!(
        run(copy.call(
            copy.object_handle(&callee).unwrap(),
            ValueHandle::Undefined,
            &[]
        ))
        .unwrap(),
        copy.object_handle(&arrow).unwrap().value()
    );
}

/// Strict calls can capture a primitive receiver in an escaping arrow.
/// Restoring either encoding preserves the original value.
#[test]
fn strict_receiver() {
    let policy = Policy::default();
    let program = run(compile(
        &Local,
        include_str!("round_trip_cases/strict_receiver.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        let Some(arrow) = run(realm.execute_owned_object(&program)).unwrap() else {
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
        let restored = copy
            .restored_object(checkpoint.object(arrow.key()).unwrap())
            .unwrap();
        for (target, arrow) in [(&realm, &arrow), (&copy, &restored)] {
            assert_eq!(
                run(target.call(target.object_handle(arrow).unwrap(), ValueHandle::Null, &[]))
                    .unwrap()
                    .raw(),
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
        run(original.execute_owned(&code)).unwrap()
    };
    let class = eval(include_str!(
        "round_trip_cases/constructor_scope_and_wrong_target.js"
    ));
    let code = run(compile(
        &Local,
        include_str!("round_trip_cases/read_obj_show.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let arrow = run(original.execute_owned_object(&code)).unwrap().unwrap();
    let string = eval(include_str!(
        "round_trip_cases/constructor_scope_and_wrong_target_2.js"
    ));
    let object = eval(include_str!("round_trip_cases/read_obj.js"));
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
        let copied = copy
            .restored_object(checkpoint.object(arrow.key()).unwrap())
            .unwrap();
        let receiver = copy
            .restored_value(
                checkpoint
                    .object(original.root_key(&object).unwrap())
                    .unwrap(),
            )
            .unwrap();
        assert_eq!(
            run(copy.call(
                copy.object_handle(&copied).unwrap(),
                ValueHandle::Undefined,
                &[]
            ))
            .unwrap(),
            copy.value_handle(&receiver).unwrap()
        );
        let Value::Object(class) = class.get().unwrap() else {
            panic!()
        };
        let Value::String(string) = string.get().unwrap() else {
            panic!()
        };
        let arrow = original.object_handle(&arrow).unwrap();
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
                bad[at + 6] = Atom::U32(arrow.id().index());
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
    const READ: &str = include_str!("round_trip_cases/private_read.raw.js");
    let policy = Policy::default();
    let mut leaks = Vec::new();
    for (view, marker) in [
        ("BigUint64Array", Atom::U32(u32::from_ne_bytes([SECRET; 4]))),
        ("Float64Array", Atom::U64(u64::from_ne_bytes([SECRET; 8]))),
    ] {
        for probe in [
            READ,
            include_str!("round_trip_cases/private_keys.raw.js"),
            include_str!("round_trip_cases/private_proxy_keys.raw.js"),
            include_str!("round_trip_cases/private_for_in.raw.js"),
            include_str!("round_trip_cases/private_proxy_for_in.raw.js"),
            include_str!("round_trip_cases/private_get.raw.js"),
            include_str!("round_trip_cases/private_own_keys.raw.js"),
            include_str!("round_trip_cases/private_has.raw.js"),
            include_str!("round_trip_cases/private_delete.raw.js"),
            include_str!("round_trip_cases/private_define.raw.js"),
            include_str!("round_trip_cases/private_set.raw.js"),
            include_str!("round_trip_cases/private_set_frozen.raw.js"),
            include_str!("round_trip_cases/private_set_refused.raw.js"),
            include_str!("round_trip_cases/private_frozen.raw.js"),
            include_str!("round_trip_cases/private_sealed.raw.js"),
            include_str!("round_trip_cases/private_lookup_getter.raw.js"),
            include_str!("round_trip_cases/private_lookup_setter.raw.js"),
            include_str!("round_trip_cases/private_enumerable.raw.js"),
            include_str!("round_trip_cases/private_has_own.raw.js"),
            include_str!("round_trip_cases/private_assign.raw.js"),
            include_str!("round_trip_cases/private_define_properties.raw.js"),
            include_str!("round_trip_cases/private_spread.raw.js"),
            include_str!("round_trip_cases/private_zip_keyed.raw.js"),
        ] {
            let script = format!(
                include_str!("round_trip_cases/private_typed_array_elements.js.in"),
                view = view,
                SECRET = SECRET,
                probe = probe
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
