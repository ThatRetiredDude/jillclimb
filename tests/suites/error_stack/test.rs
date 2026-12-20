//! Error stack access and writes through the public execution interface.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_host::{Local, run};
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

/// The inherited accessors retain their specified metadata. The getter
/// exposes no frames and never reads public error properties.
#[test]
fn getter_and_metadata() {
    check(include_str!("cases/getter_and_metadata.js"));
}

/// The getter checks the receiver's own brand without following a proxy.
/// Neither accessor accepts primitives and the setter never coerces values.
#[test]
fn receiver_and_argument_checks() {
    check(include_str!("cases/receiver_and_argument_checks.js"));
}

/// Assignment creates an ordinary own data property. Deleting it
/// restores access to the redacted trace even after public rebinding.
#[test]
fn shadowing() {
    check(include_str!("cases/shadowing.js"));
}

/// The setter ignores inherited blockers, invokes own setters and
/// propagates each abrupt completion independently of the caller's mode.
#[test]
fn own_setters_and_rejections() {
    check(include_str!("cases/own_setters_and_rejections.js"));
}

/// Copying the setter to its receiver can repeatedly invoke the same
/// setter. Only metered frames grow and exhaustion bypasses guest catch.
#[test]
fn recursive_assignment() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = include_str!("cases/recursive_assignment.js");
            let mut policy = Policy::permissive();
            policy.set(Resource::Frames, Limit::Finite(512));
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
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

/// Both encodings retain detached accessor identities, the redacted brand,
/// and an own override shared by aliases of the original error.
#[test]
fn snapshot_round_trip() {
    let policy = Policy::default();
    let options = CompileOptions::default();
    let setup = include_str!("cases/snapshot_round_trip_setup.js");
    let verify = include_str!("cases/snapshot_round_trip_verify.js");
    let first = run(compile(&Local, setup, options, &policy)).unwrap();
    let next = run(compile(&Local, verify, options, &policy)).unwrap();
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
        assert_eq!(run(realm.execute(&next)).unwrap(), Value::Boolean(true));
        assert_eq!(run(restored.execute(&next)).unwrap(), Value::Boolean(true));
    }
}

/// Only the final guest unwind survives catch and native callback dispatch.
#[test]
fn exception_frames() {
    use jillclimb::{ExceptionTrace, Goal, GuestFrame};

    let source = include_str!("cases/trace.js");
    let policy = Policy::default();
    let mut frames: [GuestFrame; 3] = Default::default();
    let mut names = [0; 32];
    let mut trace = ExceptionTrace::new(&mut frames, &mut names);
    for goal in [Goal::Script, Goal::Module] {
        let options = CompileOptions { goal, strict: true };
        let program = run(compile(&Local, source, options, &policy)).unwrap();
        let realm = Realm::new(&Local, &policy);
        assert!(matches!(
            run(realm.execute_with_trace(&program, &mut trace)),
            Err(ExecutionError::Exception(thrown)) if thrown.object().is_some()
        ));
        assert!(!trace.truncated());
        let mut iter = trace.frames();
        for expected in ["parseRow", "readRows"] {
            let (frame, name) = iter.next().unwrap();
            assert_eq!(String::from_utf16(name.unwrap()).unwrap(), expected);
            assert!(!frame.name_truncated);
            let span = frame.source.clone().unwrap();
            assert!(
                source[span.start as usize..span.end as usize]
                    .starts_with(&format!("function {expected}("))
            );
        }
        let (top, name) = iter.next().unwrap();
        assert!(top.function.is_none() && top.source.is_none() && name.is_none());
        assert_eq!(iter.len(), 0);
    }
}

/// Native continuations must attribute a deferred throw to the original
/// callback even if iterator cleanup throws the very same primitive.
#[test]
fn deferred_native_unwind() {
    use jillclimb::{ExceptionTrace, Goal, GuestFrame};

    let policy = Policy::permissive();
    let mut frames: [GuestFrame; 3] = Default::default();
    let mut names = [0; 16];
    let mut trace = ExceptionTrace::new(&mut frames, &mut names);
    for goal in [Goal::Script, Goal::Module] {
        for mode in [
            "absent",
            "success",
            "different",
            "same",
            "getter",
            "function",
            "visit",
            "group",
            "normal",
        ] {
            let source = include_str!("cases/native_unwind.js.in").replace("MODE", mode);
            let options = CompileOptions { goal, strict: true };
            let program = run(compile(&Local, &source, options, &policy)).unwrap();
            let realm = Realm::new(&Local, &policy);
            assert!(matches!(
                run(realm.execute_with_trace(&program, &mut trace)),
                Err(ExecutionError::Exception(thrown)) if thrown.raw() == Value::Number(7.0)
            ));
            let captured: Vec<_> = trace
                .frames()
                .map(|(_, name)| name.map(String::from_utf16_lossy))
                .collect();
            // Normal close has no pending throw. Its cleanup error wins.
            let origin = if mode == "normal" {
                "cleanup"
            } else {
                "parseRow"
            };
            assert_eq!(
                captured,
                [Some(origin.into()), Some("readRows".into()), None],
                "{goal:?} mode {mode}"
            );
            assert!(!trace.truncated());
        }
    }
}

/// The same bytecode can report different host instance names. Coordinates
/// come from call and throw instructions, never the span of the function.
#[test]
fn named_backtrace() {
    use jillclimb::{
        CacheReader, ExceptionTrace, Goal, GuestFrame, SourceSite, compile_with_sites, export_cache,
    };

    let policy = Policy::default();
    let source = include_str!("cases/rows.js");
    let mut slots: [GuestFrame; 3] = Default::default();
    let mut names = [0; 16];
    let mut trace = ExceptionTrace::new(&mut slots, &mut names);
    let mut sites = [SourceSite::default(); 8];
    for goal in [Goal::Script, Goal::Module] {
        let options = CompileOptions {
            goal,
            strict: false,
        };
        let compiled = run(compile_with_sites(
            &Local, source, options, &policy, &mut sites,
        ))
        .unwrap();
        // Opting in cannot change a cache record or its verification cost.
        let ordinary = run(compile(&Local, source, options, &policy)).unwrap();
        assert_eq!(ordinary.verify_work(), compiled.program().verify_work());
        let mut expected = export_cache(&ordinary);
        let mut actual = export_cache(compiled.program());
        loop {
            let record = expected.next_record().unwrap();
            assert_eq!(record, actual.next_record().unwrap());
            if record.is_none() {
                break;
            }
        }
        for name in ["worker", "batch-2"] {
            let realm = Realm::new(&Local, &policy).with_name(name);
            assert!(matches!(
                run(realm.execute_with_trace(compiled.program(), &mut trace)),
                Err(ExecutionError::Exception(thrown)) if thrown.object().is_some()
            ));
            let display = compiled.display_trace(&realm, "rows.js", &trace);
            let output = format!("{display}");
            assert_eq!(
                output,
                format!("parseRow@rows.js:2:18\nreadRows@rows.js:5:11\n{name}@rows.js:7:9")
            );
        }
    }
}

/// A rethrow starts a fresh unwind. A thrown primitive still has a site.
/// Positions count UTF-16 units and JS line terminators, not UTF-8 bytes.
#[test]
fn precise_sites() {
    use jillclimb::{ExceptionTrace, GuestFrame, SourceSite, compile_with_sites};

    let policy = Policy::default();
    let columns = include_str!("cases/trace_columns.js.in")
        .replace("CRLF", "\r\n")
        .replace("LS", "\u{2028}")
        .replace("PS", "\u{2029}");
    let mut slots: [GuestFrame; 3] = Default::default();
    let mut names = [0; 16];
    let mut trace = ExceptionTrace::new(&mut slots, &mut names);
    let mut sites = [SourceSite::default(); 32];
    for (source, expected) in [
        // Both .stack and .name have guest getters that throw.
        (
            include_str!("cases/trace.js"),
            "parseRow@rows.js:8:9\nreadRows@rows.js:12:14\nworker@rows.js:27:9",
        ),
        (
            include_str!("cases/rethrow.js"),
            "readRows@rows.js:8:11\nworker@rows.js:11:9",
        ),
        (
            include_str!("cases/number.js"),
            "parseRow@rows.js:2:9\nreadRows@rows.js:5:11\nworker@rows.js:7:9",
        ),
        (
            columns.as_str(),
            "parseRow@rows.js:2:34\nworker@rows.js:4:9",
        ),
        (
            include_str!("cases/trace_group.raw.js"),
            "worker@rows.js:1:18",
        ),
        (
            include_str!("cases/trace_bare.raw.js"),
            "worker@rows.js:1:7",
        ),
        (
            include_str!("cases/trace_comment.raw.js"),
            "worker@rows.js:1:27",
        ),
        // The second tag calls a number. Point to its own opening backtick.
        (
            include_str!("cases/trace_tagged.raw.js"),
            "worker@rows.js:4:3",
        ),
        // Direct eval shares its caller's referrer but has its own instructions.
        (
            include_str!("cases/trace_eval.js"),
            "<anonymous>@<unknown>\nworker@rows.js:1:5",
        ),
    ] {
        let compiled = run(compile_with_sites(
            &Local,
            source,
            CompileOptions::default(),
            &policy,
            &mut sites,
        ))
        .unwrap();
        let realm = Realm::new(&Local, &policy).with_name("worker");
        assert!(matches!(
            run(realm.execute_with_trace(compiled.program(), &mut trace)),
            Err(ExecutionError::Exception(_))
        ));
        let fuel = realm.used(Resource::Fuel).unwrap();
        let output = compiled
            .display_trace(&realm, "rows.js", &trace)
            .to_string();
        assert_eq!(output, expected);
        assert_eq!(realm.used(Resource::Fuel).unwrap(), fuel);
    }
}

/// Missing map entries never borrow a nearby position. A short frame buffer
/// cannot turn its last function into the instance name.
#[test]
fn short_diagnostic_buffers() {
    use jillclimb::{ExceptionTrace, GuestFrame, SourceSite, compile_with_sites};

    let source = include_str!("cases/rows.js");
    let policy = Policy::default();
    let mut sites = [SourceSite::default(); 4];
    let mut frames: [GuestFrame; 3] = Default::default();
    let mut names = [0; 16];
    for (site_count, frame_count, name_units, expected) in [
        (
            0,
            3,
            16,
            "parseRow@rows.js\nreadRows@rows.js\nw\\@1\\n@rows.js",
        ),
        (
            1,
            3,
            16,
            "parseRow@rows.js\nreadRows@rows.js\nw\\@1\\n@rows.js:7:9",
        ),
        (4, 2, 11, "parseRow@<unknown>\nrea…@<unknown>"),
        (4, 0, 0, ""),
    ] {
        let compiled = run(compile_with_sites(
            &Local,
            source,
            CompileOptions::default(),
            &policy,
            &mut sites[..site_count],
        ))
        .unwrap();
        assert_eq!(compiled.sites_needed(), 4);
        let realm = Realm::new(&Local, &policy).with_name("w@1\n");
        let mut trace = ExceptionTrace::new(&mut frames[..frame_count], &mut names[..name_units]);
        assert!(matches!(
            run(realm.execute_with_trace(compiled.program(), &mut trace)),
            Err(ExecutionError::Exception(thrown)) if thrown.object().is_some()
        ));
        assert_eq!(trace.truncated(), frame_count < 3);
        let output = compiled
            .display_trace(&realm, "rows.js", &trace)
            .to_string();
        assert_eq!(output, expected);
    }
}

/// An older closure can use the very same function index and instruction.
/// Its caller's source table and instance label must not leak into that frame.
#[test]
fn retained_closure_uses_its_own_origin() {
    use jillclimb::{ExceptionTrace, GuestFrame, SourceSite, compile_with_sites};

    let policy = Policy::default();
    let options = CompileOptions::default();
    let prior = run(compile(
        &Local,
        include_str!("cases/trace_old.js"),
        options,
        &policy,
    ))
    .unwrap();
    let mut sites = [SourceSite::default(); 4];
    let current = run(compile_with_sites(
        &Local,
        include_str!("cases/trace_current.js"),
        options,
        &policy,
        &mut sites,
    ))
    .unwrap();
    let original = Realm::new(&Local, &policy).with_name("first");
    run(original.execute(&prior)).unwrap();
    let mut saved = Output::new(Encoding::Varint);
    let checkpoint = original.snapshot(&mut saved).unwrap();
    let restored = run(Realm::restore(
        &Local,
        &policy,
        &checkpoint,
        &mut saved.input(),
    ))
    .unwrap();
    assert!(restored.name().is_none());
    let restored = restored.with_name("second");
    for (realm, name) in [(&original, "first"), (&restored, "second")] {
        let mut frames: [GuestFrame; 2] = Default::default();
        let mut names = [0; 8];
        let mut trace = ExceptionTrace::new(&mut frames, &mut names);
        assert!(matches!(
            run(realm.execute_with_trace(current.program(), &mut trace)),
            Err(ExecutionError::Exception(thrown)) if thrown.object().is_some()
        ));
        let output = current.display_trace(realm, "new.js", &trace).to_string();
        assert_eq!(output, format!("prior@<unknown>\n{name}@new.js:4:6"));
    }
}
