//! Collection at instruction boundaries and across suspension.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{CompileOptions, Policy, Realm, Resource, Value, compile};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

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
