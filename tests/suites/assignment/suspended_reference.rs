//! A computed logical assignment suspended before and after `GetValue`.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{
    CompileOptions, Policy, Program, Realm, Value, compile, export_cache, import_cache,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

const START: &str = include_str!("suspended_reference_cases/start.js");

const SELECT: &str = include_str!("suspended_reference_cases/select.js");

// GetValue replaces the reference's name with the converted key. PutValue
// must use that same name even if coercion would now yield a different key.
const WRITE: &str = include_str!("suspended_reference_cases/write.js");

const RETURN: &str = include_str!("suspended_reference_cases/return.js");

const THROW: &str = include_str!("suspended_reference_cases/throw.js");

fn cached(source: &str) -> Program<Vec<u8>> {
    let options = CompileOptions::default();
    let policy = Policy::default();
    let compiled = run(compile(&Local, source, options, &policy)).unwrap();
    run(import_cache(
        &Local,
        source,
        options,
        &policy,
        &mut export_cache(&compiled),
    ))
    .unwrap()
}

fn check(realm: &Realm<'_, Local>, program: &Program<Vec<u8>>) {
    assert_eq!(run(realm.execute(program)).unwrap(), Value::Boolean(true));
}

/// Restore each pause in two encodings. Normal resumption must preserve the
/// original receiver and converted key. Abrupt resumption must skip the write.
#[test]
fn resumes_computed_reference() {
    let stages = [START, SELECT].map(cached);
    let endings = [WRITE, RETURN, THROW].map(cached);
    let policy = Policy::default();
    for ending in &endings {
        let realm = Realm::new(&Local, &policy);
        for (index, stage) in stages.iter().enumerate() {
            check(&realm, stage);
            for codec in [Encoding::Fixed, Encoding::Varint] {
                let mut dump = Output::new(codec);
                let checkpoint = realm.snapshot(&mut dump).unwrap();
                let restored = run(Realm::restore(
                    &Local,
                    &policy,
                    &checkpoint,
                    &mut dump.input(),
                ))
                .unwrap();
                for remaining in &stages[index + 1..] {
                    check(&restored, remaining);
                }
                check(&restored, ending);
            }
        }
        check(&realm, ending);
    }
}
