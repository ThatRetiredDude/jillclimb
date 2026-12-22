//! Collection at instruction boundaries and across suspension.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{
    CompileOptions, Goal, Limit, Policy, Realm, Resource, Value, ValueHandle, compile,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

const ROW_MEMORY: Limit = Limit::Finite(8 * 1024 * 1024);

/// Reusing a fixed working set bounds memory even in one evaluation,
/// while borrowed arguments and a partly built spread list retain their alias.
#[test]
fn bounded_script() {
    let policy = Policy::permissive();
    let script = |text| run(compile(&Local, text, CompileOptions::default(), &policy)).unwrap();
    let setup = script(include_str!("cases/bounded_script.js"));
    let realm = Realm::new(&Local, &policy);
    run(realm.execute(&setup)).unwrap();
    let short = script(include_str!("cases/short.js"));
    let long = script(include_str!("cases/long.js"));
    assert_eq!(run(realm.execute(&short)).unwrap(), Value::Boolean(true));
    let memory = realm.used(Resource::MemoryBytes).unwrap();
    assert_eq!(run(realm.execute(&long)).unwrap(), Value::Boolean(true));
    assert!(realm.used(Resource::MemoryBytes).unwrap() <= 2 * memory);
}

/// After a live peak the host can request GC once ready jobs drain.
/// Both copies can settle the pending promise and regrow with identical fuel.
#[test]
fn temporary_rows() {
    use jillclimb::{Limit, ValueHandle};

    let mut policy = Policy::permissive();
    policy.set(Resource::MemoryBytes, Limit::Finite(32 << 20));
    let script = |text| run(compile(&Local, text, CompileOptions::default(), &policy)).unwrap();
    let setup = script(include_str!("cases/temporary_rows.js"));
    let wake = script(include_str!("cases/wake_rows.js"));
    let realm = Realm::new(&Local, &policy);
    let promise = run(realm.execute_owned_object(&setup)).unwrap().unwrap();
    let before = realm.used(Resource::Fuel).unwrap();
    assert!(!run(realm.collect_idle()).unwrap());
    assert_eq!(realm.used(Resource::Fuel).unwrap(), before);
    assert!(run(realm.run_next_job()).unwrap());
    assert!(realm.used(Resource::MemoryBytes).unwrap() > 2 << 20);
    let before = realm.used(Resource::Fuel).unwrap();
    assert!(run(realm.collect_idle()).unwrap());
    assert!(realm.used(Resource::Fuel).unwrap() > before);
    let memory = realm.used(Resource::MemoryBytes).unwrap();
    assert!(memory < 2 << 20, "{memory}");
    let fuel = realm.used(Resource::Fuel).unwrap();
    let mut output = Output::new(Encoding::Varint);
    let checkpoint = realm.snapshot(&mut output).unwrap();
    let restored = run(Realm::restore(
        &Local,
        &policy,
        &checkpoint,
        &mut output.input(),
    ))
    .unwrap();
    let other = restored
        .restored_object(checkpoint.object(promise.key()).unwrap())
        .unwrap();
    for (current, root) in [(&realm, &promise), (&restored, &other)] {
        assert_eq!(current.used(Resource::MemoryBytes).unwrap(), memory);
        assert_eq!(current.used(Resource::Fuel).unwrap(), fuel);
        let result = || {
            current
                .promise_result(current.object_handle(root).unwrap())
                .unwrap()
        };
        assert_eq!(result(), None);
        run(current.execute(&wake)).unwrap();
        while run(current.run_next_job()).unwrap() {}
        assert_eq!(result(), Some(ValueHandle::Boolean(true)));
    }
    for resource in [Resource::MemoryBytes, Resource::Fuel] {
        assert_eq!(
            realm.used(resource).unwrap(),
            restored.used(resource).unwrap()
        );
    }
}

/// Discard dead frames and dormant reactions. Keep private register
/// references, queued jobs and the live suspended generator on restore.
#[test]
fn parked_frames_and_jobs() {
    let policy = Policy::default();
    let script = |text| run(compile(&Local, text, CompileOptions::default(), &policy)).unwrap();
    let setup = script(include_str!("cases/parked_frames_and_jobs.js"));
    let resume = script(include_str!("cases/resume.js"));
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&setup)).unwrap(), Value::Number(21.0));
    let mut output = Output::new(Encoding::Varint);
    let checkpoint = realm.snapshot(&mut output).unwrap();
    assert_eq!(checkpoint.budget().used(Resource::Frames), 2);
    let restored = run(Realm::restore(
        &Local,
        &policy,
        &checkpoint,
        &mut output.input(),
    ))
    .unwrap();
    for current in [&realm, &restored] {
        while run(current.run_next_job()).unwrap() {}
        assert_eq!(run(current.execute(&resume)).unwrap(), Value::Number(42.0));
        assert_eq!(current.used(Resource::Frames).unwrap(), 0);
    }
    assert_eq!(
        realm.used(Resource::Fuel).unwrap(),
        restored.used(Resource::Fuel).unwrap()
    );
}

/// The only host root of a nested binding keeps its receiver, aliases and
/// suspended generator reachable through VM collection and snapshot restore.
#[test]
fn owned_bound_generator() {
    use jillclimb::{ExecutionError, Fault};

    let policy = Policy::permissive();
    let script = |text| run(compile(&Local, text, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    let setup = script(include_str!("cases/owned_bound_generator.js"));
    let make_garbage = script(include_str!("cases/bounded_script.js"));
    let collect = script(include_str!("cases/short.js"));
    run(realm.execute(&make_garbage)).unwrap();
    let method = run(realm.execute_owned_object(&setup)).unwrap().unwrap();
    let handle = realm.object_handle(&method).unwrap();
    assert_eq!(
        run(realm.call(handle, ValueHandle::Undefined, &[])).unwrap(),
        ValueHandle::Number(21.0)
    );
    let borrowed = realm.object_handle(&method).unwrap();
    assert_eq!(run(realm.execute(&collect)).unwrap(), Value::Boolean(true));
    assert!(!realm.owns_object(borrowed));
    let before_save = realm.object_handle(&method).unwrap();
    let fuel = realm.used(Resource::Fuel).unwrap();
    let mut output = Output::new(Encoding::Varint);
    let checkpoint = realm.snapshot(&mut output).unwrap();
    assert!(!realm.owns_object(before_save));
    let copy = run(Realm::restore(
        &Local,
        &policy,
        &checkpoint,
        &mut output.input(),
    ))
    .unwrap();
    let saved = checkpoint.object(method.key()).unwrap();
    let resumed = copy.restored_object(saved).unwrap();
    assert!(matches!(
        copy.object_handle(&method),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
    for (instance, root) in [(&realm, &method), (&copy, &resumed)] {
        assert_eq!(instance.used(Resource::Fuel).unwrap(), fuel);
        let current = instance.object_handle(root).unwrap();
        assert_eq!(
            run(instance.call(current, ValueHandle::Undefined, &[])).unwrap(),
            ValueHandle::Number(42.0)
        );
    }
    assert_eq!(
        realm.used(Resource::Fuel).unwrap(),
        copy.used(Resource::Fuel).unwrap()
    );
}

/// A standalone module stays within the quota before returning or first
/// suspending. Discarded code and scope slots precede the module's own.
#[test]
fn bounded_module() {
    let mut policy = Policy::permissive();
    policy.set(Resource::MemoryBytes, ROW_MEMORY);
    let program = |text, goal| {
        let options = CompileOptions {
            goal,
            strict: false,
        };
        run(compile(&Local, text, options, &policy)).unwrap()
    };
    for (text, asynchronous) in [
        (include_str!("cases/module_turn.js"), false),
        (include_str!("cases/await_module.js"), true),
    ] {
        let realm = Realm::new(&Local, &policy);
        for setup in [
            include_str!("cases/replace_rows.js"),
            include_str!("cases/discarded_scope.js"),
        ] {
            run(realm.execute(&program(setup, Goal::Script))).unwrap();
        }
        let module = program(text, Goal::Module);
        if asynchronous {
            let promise = run(realm.execute_owned_object(&module)).unwrap().unwrap();
            let result = || {
                let handle = realm.object_handle(&promise).unwrap();
                realm.promise_result(handle).unwrap()
            };
            assert_eq!(result(), None);
            while run(realm.run_next_job()).unwrap() {}
            assert_eq!(result(), Some(ValueHandle::Undefined));
        } else {
            assert_eq!(run(realm.execute(&module)).unwrap(), Value::Undefined);
        }
    }
}

/// An await job and a queued reaction each collect without advancing the
/// queue, and settle the same module after a snapshot round trip.
#[test]
fn bounded_jobs() {
    let mut policy = Policy::permissive();
    policy.set(Resource::MemoryBytes, ROW_MEMORY);
    let realm = Realm::new(&Local, &policy);
    let program = |text, goal| {
        let options = CompileOptions {
            goal,
            strict: false,
        };
        run(compile(&Local, text, options, &policy)).unwrap()
    };
    let setup = program(include_str!("cases/replace_rows.js"), Goal::Script);
    run(realm.execute(&setup)).unwrap();
    let module = program(include_str!("cases/job_turn.js"), Goal::Module);
    let promise = run(realm.execute_owned_object(&module)).unwrap().unwrap();
    let mut output = Output::new(Encoding::Varint);
    let checkpoint = realm.snapshot(&mut output).unwrap();
    let restored = run(Realm::restore(
        &Local,
        &policy,
        &checkpoint,
        &mut output.input(),
    ))
    .unwrap();
    let other = restored
        .restored_object(checkpoint.object(promise.key()).unwrap())
        .unwrap();
    for (current, root) in [(&realm, &promise), (&restored, &other)] {
        let result = || {
            let handle = current.object_handle(root).unwrap();
            current.promise_result(handle).unwrap()
        };
        assert_eq!(result(), None);
        while run(current.run_next_job()).unwrap() {}
        assert_eq!(result(), Some(ValueHandle::Undefined));
    }
    assert_eq!(
        realm.used(Resource::Fuel).unwrap(),
        restored.used(Resource::Fuel).unwrap()
    );
}

/// The host's rooted callee and its guest argument keep their identity
/// while temporary handles expire during a single call.
#[test]
fn bounded_host_call() {
    let mut policy = Policy::permissive();
    policy.set(Resource::MemoryBytes, ROW_MEMORY);
    let script = |text| run(compile(&Local, text, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    run(realm.execute(&script(include_str!("cases/discarded_scope.js")))).unwrap();
    let method = run(realm.execute_owned_object(&script(include_str!("cases/replace_rows.js"))))
        .unwrap()
        .unwrap();
    let borrowed = realm.object_handle(&method).unwrap();
    let input = ValueHandle::Object(borrowed);
    let result = run(realm.call_object(&method, input, &[input])).unwrap();
    assert!(!realm.owns_object(borrowed));
    assert_eq!(
        result,
        ValueHandle::Object(realm.object_handle(&method).unwrap())
    );
}
