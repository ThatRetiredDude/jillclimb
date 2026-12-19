//! Observable joint iteration through the public compiler, VM and codecs.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{
    Budget, CompileOptions, ExecutionError, Fault, Limit, ObjectId, Policy, Realm, Resource, Value,
    compile,
};
use jillclimb_call::{BuiltinStep, Call, CallStep, WorkStep};
use jillclimb_heap::{GeneratorState, Heap, JointItem, JointKind, ObjectKind, ZipMode};
use jillclimb_host::{Local, run};
use jillclimb_intrinsic::{Builtin, FunctionMethod, Intrinsic, WellKnownSymbol};
use jillclimb_iterator_joint_step::Resume;
use jillclimb_snapshot_examples::{Encoding, Output};

fn check(source: &str) {
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|e| panic!("compile {source}: {e}"));
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let result = run(realm.execute(&code)).unwrap_or_else(|e| panic!("execute {source}: {e}"));
        assert_eq!(result, Value::Boolean(true), "{source}");
    }
}

/// Concatenation reads all opening methods at creation, calls each lazily
/// with the original receiver, and closes only a suspended input.
#[test]
fn concatenation() {
    check(include_str!("cases/concatenation.js"));
}

/// An invalid source is rejected eagerly. Failure of the cached opening
/// method happens lazily and permanently completes the helper.
#[test]
fn concat_errors() {
    check(include_str!("cases/concat_errors.js"));
}

/// Shortest mode and return close live inputs in reverse acquisition
/// order. A later close error must never hide the first throw.
#[test]
fn shortest() {
    check(include_str!("cases/shortest.js"));
}

/// Strict exhaustion of the first input probes later done getters but
/// never reads value or steps an input beyond the first mismatch.
#[test]
fn strict() {
    check(include_str!("cases/strict.js"));
}

/// An undefined yield still counts as a value. Strict mode rejects a
/// later exhaustion and longest mode emits exactly one all-undefined row.
#[test]
fn undefined_yield_is_distinct_from_exhaustion() {
    check(include_str!(
        "cases/undefined_yield_is_distinct_from_exhaustion.js"
    ));
}

/// A strict end probe that throws in done closes only the remaining
/// inputs. Neither a value getter nor a failing return can replace it.
#[test]
fn strict_end_probe_keeps_the_original_throw() {
    check(include_str!(
        "cases/strict_end_probe_keeps_the_original_throw.js"
    ));
}

/// Longest mode consumes at most one padding value per iterator. A
/// still-open padding iterator is closed even for zero inputs.
#[test]
fn longest() {
    check(include_str!("cases/longest.js"));
}

/// An abrupt inner acquisition closes previous inputs before the
/// outer iterator. An outer step failure must not close the outer.
#[test]
fn acquisition_errors() {
    check(include_str!("cases/acquisition_errors.js"));
}

/// Malformed step results and throwing result accessors close the other
/// live inputs, preserve the error, and complete the helper permanently.
#[test]
fn abrupt_step_results() {
    check(include_str!("cases/abrupt_step_results.js"));
}

/// Separate captures of the same object can have different next methods.
/// The first invalid return result wins over a later close exception.
#[test]
fn aliased_inputs() {
    check(include_str!("cases/aliased_inputs.js"));
}

/// Reject non-object iterators immediately, never close a failed
/// acquisition and never inspect a completed padding result's value.
#[test]
fn incomplete_acquisition() {
    check(include_str!("cases/incomplete_acquisition.js"));
}

/// Keyed zip snapshots all keys, rechecks enumerability after each
/// effect, omits undefined entries and creates null-prototype rows.
#[test]
fn keyed() {
    check(include_str!("cases/keyed.js"));
}

/// Inherited traps see the original receiver. Opening occurs lazily,
/// through the captured method, after its supplying proxy is revoked.
#[test]
fn inherited_traps() {
    check(include_str!("cases/inherited_traps.js"));
}

/// A protected ownKeys list is fixed before descriptor and value
/// lookups. Each key observes the current descriptor and a separate get.
#[test]
fn protected_keys() {
    check(include_str!("cases/protected_keys.js"));
}

/// A descriptor error closes only previously opened inputs. Duplicate
/// proxy keys and revoked sources fail before any keys can be acquired.
#[test]
fn protected_failures() {
    check(include_str!("cases/protected_failures.js"));
}

/// A strict probe bypasses value and keeps the mismatch error through
/// a failed return. Ordinary stepping reads both protected properties.
#[test]
fn protected_step() {
    check(include_str!("cases/protected_step.js"));
}

/// A value getter failure removes only its own iterator. The remaining
/// inputs close in reverse order and the first error completes the helper.
#[test]
fn failed_row() {
    check(include_str!("cases/failed_row.js"));
}

/// Options are inspected before acquiring any iterator. Reject invalid
/// mode types without coercion and do not read padding outside longest.
#[test]
fn options() {
    check(include_str!("cases/options.js"));
}

/// Early return completes the helper before closing. Normal iteration
/// and return after a yield keep it busy during all guest callbacks.
#[test]
fn reentry() {
    check(include_str!("cases/reentry.js"));
}

/// Borrowed helper methods act on their receiver across both codecs.
/// A strict mismatch completes just that iterator and cannot throw again.
#[test]
fn borrowed_methods_follow_the_receiver() {
    replay(
        include_str!("cases/borrowed_methods_follow_the_receiver_setup.js"),
        include_str!("cases/borrowed_methods_follow_the_receiver_check.js"),
    );
}

/// Both encodings retain suspended concat and longest zip state, aliases,
/// live methods and padding, including symbol keys and large integers.
#[test]
fn snapshots() {
    replay(
        include_str!("cases/snapshots_setup.js"),
        include_str!("cases/snapshots_check.js"),
    );
}

/// A zip source and its bound next method own different adjacent records.
/// Restore must retain both receivers and every argument across an empty zip.
#[test]
fn bound_sources_survive_restore() {
    replay(
        include_str!("cases/bound_sources_survive_restore_setup.js"),
        include_str!("cases/bound_sources_survive_restore_check.js"),
    );
}

/// A revoked source cannot be looked up again. Its previously captured
/// next method remains callable with the same receiver and closed-over state.
#[test]
fn revoked_snapshot() {
    replay(
        include_str!("cases/revoked_snapshot_setup.js"),
        include_str!("cases/revoked_snapshot_check.js"),
    );
}

/// A parked generator, a sliding window and a closure over the first row
/// survive restore. Nested iterator calls keep independent registers and
/// close the earlier source when the shorter sequence finishes.
#[test]
fn parked_window_and_nested_join() {
    replay(
        include_str!("cases/parked_window_and_nested_join_setup.js"),
        include_str!("cases/parked_window_and_nested_join_check.js"),
    );
}

/// Padding cannot create a row after the last real yield, even when
/// every column is undefined. Concat must then open the tail exactly once.
#[test]
fn exhausted_columns_do_not_extend_a_restored_iterator() {
    replay(
        include_str!("cases/exhausted_columns_do_not_extend_a_restored_iterator_setup.js"),
        include_str!("cases/exhausted_columns_do_not_extend_a_restored_iterator_check.js"),
    );
}

fn replay(before: &str, after: &str) {
    let compile_source = |source: &str| {
        run(compile(
            &Local,
            source,
            CompileOptions::default(),
            &Policy::default(),
        ))
        .unwrap()
    };
    let setup = compile_source(before);
    let resume = compile_source(after);
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&setup)).unwrap(), Value::Boolean(true));
            let mut snapshot = Output::new(encoding);
            let checkpoint = realm.snapshot(&mut snapshot).unwrap();
            assert_eq!(run(realm.execute(&resume)).unwrap(), Value::Boolean(true));
            let final_state = realm.snapshot(&mut Output::new(encoding)).unwrap();
            let used = final_state.budget().used(Resource::Fuel);
            assert!(used > checkpoint.budget().used(Resource::Fuel));
            let mut ceiling = policy.clone();
            ceiling.set(Resource::Fuel, Limit::Finite(used));
            let restored = run(Realm::restore(
                &Local,
                &ceiling,
                &checkpoint,
                &mut snapshot.input(),
            ))
            .unwrap();
            assert_eq!(
                run(restored.execute(&resume)).unwrap(),
                Value::Boolean(true)
            );
            let final_state = restored.snapshot(&mut Output::new(encoding)).unwrap();
            assert_eq!(used, final_state.budget().used(Resource::Fuel));

            ceiling.set(Resource::Fuel, Limit::Finite(used.checked_sub(1).unwrap()));
            let short = run(Realm::restore(
                &Local,
                &ceiling,
                &checkpoint,
                &mut snapshot.input(),
            ))
            .unwrap();
            assert!(jillclimb_host::poll(short.execute(&resume)).is_pending());
        }
    }
}

/// Nested opening and stepping uses metered VM frames. A single quota
/// cannot be caught by guest code, even under a permissive policy.
#[test]
fn nesting() {
    exercise_frames(include_str!("cases/nesting.js"));
}

/// Nested proxy callbacks use the same guest frame quota and bounded
/// native dispatch loop as ordinary helper calls.
#[test]
fn nested_traps() {
    exercise_frames(include_str!("cases/nested_traps.js"));
}

fn create_pair(
    heap: &mut Heap<Local>,
    budget: &mut Budget,
    kind: JointKind,
) -> (ObjectId, JointItem) {
    let slots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 5;
    run(heap.reserve(&Local, budget, slots, 0)).unwrap();
    heap.initialize_roots(&Local, budget).unwrap();
    let object = heap
        .create_object(&Local, budget, ObjectKind::Ordinary, None)
        .unwrap();
    heap.install_intrinsic(Intrinsic::IteratorHelperPrototype, object)
        .unwrap();
    let next = ObjectKind::Builtin(Builtin::Function(FunctionMethod::Call));
    let method = heap.create_object(&Local, budget, next, None).unwrap();
    let item = JointItem {
        object,
        method: Some(method),
        key: None,
        padding: Value::Undefined,
        done: false,
    };
    let id = run(heap.create_joint_iterator(&Local, budget, kind, 2, |_| Ok(item))).unwrap();

    (id, item)
}

fn prepare_pair(heap: &mut Heap<Local>, budget: &mut Budget, id: ObjectId) -> Resume {
    let call = Call {
        receiver: Value::Object(id),
        new_target: None,
        args: &[],
    };
    let work = run(jillclimb_iterator_joint_step::begin(
        &Local,
        budget,
        heap,
        jillclimb_iterator_state::Command::Next,
        call,
    ))
    .unwrap();
    let WorkStep::Prepare {
        slots: 2,
        resume: prepare,
    } = work
    else {
        panic!("{work:?}")
    };
    prepare
}

/// Every cut between preparing a row and closing after a guest throw stops
/// outside the guest. Only the fully funded close completes the helper.
#[test]
fn a_fuel_cut_never_publishes_a_partial_close() {
    let attempt = |limits: &Policy| {
        let mut heap = Heap::new();
        let mut budget = Budget::new(limits);
        let (id, item) = create_pair(&mut heap, &mut budget, JointKind::Zip(ZipMode::Shortest));
        let prepare = prepare_pair(&mut heap, &mut budget, id);
        let slots = heap.slot_count().unwrap();
        let start = budget.used(Resource::Fuel);
        let marker = Value::Object(item.object);
        let mut row = [Value::Null; 2];
        let step = run(prepare.resume(
            &Local,
            &mut budget,
            &mut heap,
            &mut row,
            Ok(Value::Undefined),
        ));
        let outcome = match step {
            Ok(WorkStep::Run(CallStep::Call {
                callee,
                receiver,
                resume,
                ..
            })) => {
                assert_eq!(Some(callee), item.method);
                assert_eq!(receiver, marker);
                run(resume.resume(&Local, &mut budget, &mut heap, &mut row, Err(marker)))
            }
            Err(fault) => Err(fault),
            Ok(other) => panic!("{other:?}"),
        };
        let ObjectKind::JointIterator(joint) = heap.kind(id).unwrap() else {
            panic!("lost helper");
        };
        assert_eq!(row, [Value::Null; 2]);
        assert_eq!(heap.slot_count().unwrap(), slots);

        match outcome {
            Err(Fault::Exhausted(Resource::Fuel)) => {
                assert_ne!(joint.state, GeneratorState::Completed);
                assert!(matches!(
                    budget.check(&Local),
                    Err(Fault::Exhausted(Resource::Fuel))
                ));
            }
            Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Throw(thrown)))) => {
                assert_eq!(thrown, marker);
                assert_eq!(joint.state, GeneratorState::Completed);
                assert!(heap.joint_item(id, 0).unwrap().done);
            }
            other => panic!("{other:?}"),
        }
        (start, budget.used(Resource::Fuel), joint.state)
    };
    for policy in [Policy::default(), Policy::permissive()] {
        let (start, end, state) = attempt(&policy);
        assert_eq!(state, GeneratorState::Completed);
        assert!(start < end);
        let mut limited = policy.clone();
        for fuel in start..=end {
            limited.set(Resource::Fuel, Limit::Finite(fuel));
            let (began, spent, state) = attempt(&limited);
            assert_eq!(began, start);
            assert!(spent <= fuel);
            assert_eq!(state == GeneratorState::Completed, fuel == end);
        }
    }
}

/// A prepared zip cannot enter a concat with the same local ID. A
/// shortest zip cannot treat a retired input as a source of padding.
#[test]
fn resumed_step_rechecks_the_kind_and_live_input() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut heap = Heap::new();
        let mut budget = Budget::new(&policy);
        let (id, item) = create_pair(&mut heap, &mut budget, JointKind::Zip(ZipMode::Shortest));
        let prepare = prepare_pair(&mut heap, &mut budget, id);
        let mut other = Heap::new();
        let mut second = Budget::new(&policy);
        let (same, _) = create_pair(&mut other, &mut second, JointKind::Concat(None));
        assert_eq!(id, same);
        let mut row = [Value::Null; 2];
        let wrong = run(prepare.resume(
            &Local,
            &mut second,
            &mut other,
            &mut row,
            Ok(Value::Undefined),
        ));
        assert!(matches!(wrong, Err(Fault::InvalidState)));
        assert_eq!(row, [Value::Null; 2]);
        assert!(matches!(other.kind(same), Ok(ObjectKind::JointIterator(j))
            if j.state == GeneratorState::SuspendedStart));

        let first = run(prepare.resume(
            &Local,
            &mut budget,
            &mut heap,
            &mut row,
            Ok(Value::Undefined),
        ))
        .unwrap();
        let WorkStep::Run(CallStep::Call { resume, .. }) = first else {
            panic!("{first:?}")
        };
        heap.finish_joint_item(&Local, &mut budget, id, 1).unwrap();
        let slots = heap.slot_count().unwrap();
        let next = run(resume.resume(
            &Local,
            &mut budget,
            &mut heap,
            &mut row,
            Ok(Value::Object(item.object)),
        ));
        assert!(matches!(next, Err(Fault::InvalidState)));
        assert_eq!(row, [Value::Undefined, Value::Null]);
        assert_eq!(heap.slot_count().unwrap(), slots);
        assert!(matches!(heap.kind(id), Ok(ObjectKind::JointIterator(j))
            if j.state == GeneratorState::Executing));
    }
}

/// Even identical helpers in different heaps cannot exchange a prepared
/// window or a reply to a guest next call. Rejection leaves both retryable.
#[test]
fn matching_joint_ids_on_distinct_heaps() {
    let policy = Policy::permissive();
    let [
        (mut heap, mut budget, id, first),
        (mut other, mut second, same, prepare),
    ] = [(), ()].map(|()| {
        let mut heap = Heap::new();
        let mut budget = Budget::new(&policy);
        let (id, _) = create_pair(&mut heap, &mut budget, JointKind::Zip(ZipMode::Shortest));
        let prepare = prepare_pair(&mut heap, &mut budget, id);
        (heap, budget, id, prepare)
    });
    assert_eq!(id, same);
    let mut row = [Value::Null; 2];
    let fuel = second.used(Resource::Fuel);
    // Rejoining the matching heap with a different payer must also fail before work.
    let wrong = run(first.resume(
        &Local,
        &mut second,
        &mut heap,
        &mut row,
        Ok(Value::Undefined),
    ));
    assert!(matches!(wrong, Err(Fault::InvalidState)));
    assert_eq!(row, [Value::Null; 2]);
    assert_eq!(second.used(Resource::Fuel), fuel);
    let wrong = run(first.resume(
        &Local,
        &mut second,
        &mut other,
        &mut row,
        Ok(Value::Undefined),
    ));
    assert!(matches!(wrong, Err(Fault::InvalidState)));
    assert_eq!(row, [Value::Null; 2]);
    assert_eq!(second.used(Resource::Fuel), fuel);
    let first = run(first.resume(
        &Local,
        &mut budget,
        &mut heap,
        &mut row,
        Ok(Value::Undefined),
    ))
    .unwrap();
    let WorkStep::Run(CallStep::Call { resume, .. }) = first else {
        panic!("{first:?}")
    };
    run(prepare.resume(
        &Local,
        &mut second,
        &mut other,
        &mut row,
        Ok(Value::Undefined),
    ))
    .unwrap();
    let fuel = second.used(Resource::Fuel);
    let wrong = run(resume.resume(&Local, &mut second, &mut other, &mut row, Err(Value::Null)));
    assert!(matches!(wrong, Err(Fault::InvalidState)));
    assert_eq!(second.used(Resource::Fuel), fuel);
    assert!(!other.joint_item(id, 0).unwrap().done);
    run(resume.resume(&Local, &mut budget, &mut heap, &mut row, Err(Value::Null))).unwrap();
    assert!(heap.joint_item(id, 0).unwrap().done);
}

/// Each resumed row needs the entire prepared register window. Invalid
/// views must neither write a prefix nor request another guest call.
#[test]
fn changed_registers_do_not_consume_a_row() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut heap = Heap::new();
        let mut budget = Budget::new(&policy);
        let (id, item) = create_pair(&mut heap, &mut budget, JointKind::Zip(ZipMode::Shortest));
        let object = item.object;
        let method = item.method.unwrap();
        for receiver in [Value::Null, Value::Object(object)] {
            let result = run(jillclimb_iterator_joint_step::begin(
                &Local,
                &mut budget,
                &mut heap,
                jillclimb_iterator_state::Command::Next,
                Call {
                    receiver,
                    new_target: None,
                    args: &[],
                },
            ));
            assert!(matches!(result, Err(Fault::InvalidState)));
            assert!(matches!(heap.kind(id), Ok(ObjectKind::JointIterator(j))
                    if j.state == GeneratorState::SuspendedStart));
        }
        let prepare = prepare_pair(&mut heap, &mut budget, id);
        let mut respond =
            |pending: Resume, heap: &mut Heap<Local>, window: &mut [Value], result| {
                run(pending.resume(&Local, &mut budget, heap, window, result))
            };
        let mut registers = [Value::Null; 3];
        for wrong in [Ok(Value::Null), Err(Value::Undefined)] {
            let r = respond(prepare, &mut heap, &mut registers[..2], wrong);
            assert!(matches!(r, Err(Fault::InvalidState)), "{r:?}");
            assert_eq!(registers, [Value::Null; 3]);
        }
        let mut resume = prepare;
        for (state, result) in [
            (GeneratorState::SuspendedStart, Ok(Value::Undefined)),
            (GeneratorState::Executing, Ok(Value::Object(object))),
            (GeneratorState::Executing, Err(Value::Number(3.0))),
        ] {
            let saved = registers;
            for len in [0, 1, 3] {
                let r = respond(resume, &mut heap, &mut registers[..len], result);
                assert!(matches!(r, Err(Fault::InvalidState)), "{r:?}");
                assert_eq!(registers, saved);
                assert!(
                    matches!(heap.kind(id), Ok(ObjectKind::JointIterator(j)) if j.state == state)
                );
                assert!(!heap.joint_item(id, 1).unwrap().done);
            }
            let step = respond(resume, &mut heap, &mut registers[..2], result).unwrap();
            if result.is_err() {
                assert!(matches!(
                    step,
                    WorkStep::Run(CallStep::Complete(BuiltinStep::Throw(Value::Number(3.0))))
                ));
            } else {
                let WorkStep::Run(CallStep::Call {
                    callee,
                    receiver,
                    resume: next,
                    ..
                }) = step
                else {
                    panic!("{step:?}")
                };
                assert_eq!(callee, method);
                assert_eq!(receiver, Value::Object(object));
                resume = next;
            }
        }
        assert_eq!(registers, [Value::Undefined, Value::Null, Value::Null]);
        assert!(heap.joint_item(id, 1).unwrap().done);
        assert!(
            matches!(heap.kind(id), Ok(ObjectKind::JointIterator(j)) if j.state == GeneratorState::Completed)
        );
        for stale in [prepare, resume] {
            assert!(matches!(
                respond(stale, &mut heap, &mut registers[..2], Ok(Value::Undefined)),
                Err(Fault::InvalidState)
            ));
        }
    }
}

fn exercise_frames(source: &'static str) {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || check(source))
        .unwrap()
        .join()
        .unwrap();
    let mut policy = Policy::permissive();
    let code = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    policy.set(Resource::Frames, Limit::Finite(12));
    let realm = Realm::new(&Local, &policy);
    assert!(matches!(
        run(realm.execute(&code)),
        Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
    ));
}

/// Input and option failures report the rejected role without observing
/// object conversion hooks, symbol descriptions or later options.
#[test]
fn rejects_inputs_without_guest_conversion() {
    check(include_str!(
        "cases/rejects_inputs_without_guest_conversion.js"
    ));
}

/// Acquisition failures close only opened iterators in reverse order.
/// Guest throws are forwarded verbatim even when a close also throws.
#[test]
fn protocol_errors_survive_close_without_repeating_effects() {
    check(include_str!(
        "cases/protocol_errors_survive_close_without_repeating_effects.js"
    ));
}

/// Restored iterators use the original error prototype and retained
/// opening method. A caught protocol error cannot replenish fuel.
#[test]
fn restored_failure_and_message_keep_their_identities_and_cost() {
    replay(
        include_str!("cases/restored_failure_and_message_keep_their_identities_and_cost_setup.js"),
        include_str!("cases/restored_failure_and_message_keep_their_identities_and_cost_check.js"),
    );
}

/// Concatenation retains the method it called and never reopens an earlier input.
#[test]
fn concat_yields_keep_the_current_capture() {
    use jillclimb_heap::{ActiveIterator, JointStep};
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::permissive());
    let (id, item) = create_pair(&mut heap, &mut budget, JointKind::Concat(None));
    let second = ActiveIterator {
        index: 1,
        iterator: item.object,
        next: item.method.unwrap(),
    };
    let first = ActiveIterator { index: 0, ..second };
    let replaced = ActiveIterator {
        iterator: second.next,
        ..second
    };
    run(heap.reserve(&Local, &mut budget, 1, 0)).unwrap();
    let kind = heap.kind(second.next).unwrap();
    let other_method = ActiveIterator {
        next: heap.create_object(&Local, &mut budget, kind, None).unwrap(),
        ..second
    };
    let mut publish = |step| heap.batch().commit_joint(&Local, &mut budget, id, step);
    for active in [first, second] {
        publish(JointStep::Enter).unwrap();
        publish(JointStep::YieldConcat(active)).unwrap();
    }
    publish(JointStep::Enter).unwrap();
    for stale in [first, replaced, other_method] {
        assert_eq!(
            publish(JointStep::YieldConcat(stale)),
            Err(Fault::InvalidState)
        );
    }
    publish(JointStep::YieldConcat(second)).unwrap();
}

/// Prepared concatenation captures the original heap even if the same
/// budget funds a second realm with identical local object indices.
#[test]
fn prepared_concat_owns_its_sources() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = run(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        let mut other = run(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        let array = heap.intrinsic(Intrinsic::ArrayPrototype).unwrap();
        assert_eq!(other.intrinsic(Intrinsic::ArrayPrototype).unwrap(), array);
        let args = [Value::Object(array)];
        let call = Call {
            receiver: Value::Undefined,
            new_target: None,
            args: &args,
        };
        let work = run(jillclimb_iterator_joint::begin(
            &Local,
            &mut budget,
            &mut heap,
            jillclimb_iterator_joint::Method::Concat,
            call,
        ))
        .unwrap();
        let WorkStep::Prepare { slots, resume } = work else {
            panic!("{work:?}")
        };
        let mut row = vec![Value::Null; slots];
        let before = other.slot_count().unwrap();
        let spent = budget.used(Resource::Fuel);
        let wrong = run(resume.resume(
            &Local,
            &mut budget,
            &mut other,
            &args,
            &mut row,
            Ok(Value::Undefined),
        ));
        assert!(matches!(wrong, Err(Fault::InvalidState)), "{wrong:?}");
        let mut peer = Budget::new(&policy);
        let wrong = run(resume.resume(
            &Local,
            &mut peer,
            &mut heap,
            &args,
            &mut row,
            Ok(Value::Undefined),
        ));
        assert!(matches!(wrong, Err(Fault::InvalidState)));
        assert_eq!(other.slot_count().unwrap(), before);
        assert_eq!(budget.used(Resource::Fuel), spent);
        assert_eq!(peer.used(Resource::Fuel), 0);
        assert!(row.iter().all(|v| matches!(v, Value::Null)));
        // A shorter argument window must not publish an empty helper;
        // a longer one must not start another source after the reserved row.
        for replacement in [&[][..], &[Value::Object(array); 2]] {
            let before = heap.slot_count().unwrap();
            let wrong = run(resume.resume(
                &Local,
                &mut budget,
                &mut heap,
                replacement,
                &mut row,
                Ok(Value::Undefined),
            ));
            assert!(matches!(wrong, Err(Fault::InvalidState)), "{wrong:?}");
            assert_eq!(budget.used(Resource::Fuel), spent);
            assert_eq!(heap.slot_count().unwrap(), before);
            assert!(row.iter().all(|v| matches!(v, Value::Null)));
        }
        let ok = run(resume.resume(
            &Local,
            &mut budget,
            &mut heap,
            &args,
            &mut row,
            Ok(Value::Undefined),
        ))
        .unwrap();
        let WorkStep::Run(CallStep::Complete(BuiltinStep::Return(Value::Object(id)))) = ok else {
            panic!("{ok:?}")
        };
        assert_eq!(heap.joint_item(id, 0).unwrap().object, array);
    }
}
