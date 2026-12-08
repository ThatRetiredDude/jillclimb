//! Assertions through the public compiler and realm used by Temporal tests.
#![forbid(unsafe_code)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{CompileOptions, Policy, Realm, Value, compile};

/// The compiled script must return true on the supplied realm.
///
/// # Panics
/// Panics if compilation or execution fails or the result differs from true.
pub fn check(realm: &Realm<'_, Local>, script: &str) {
    let program = run(compile(
        &Local,
        script,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|e| panic!("compile {script}: {e}"));
    let value = run(realm.execute(&program)).unwrap_or_else(|e| panic!("execute {script}: {e}"));
    assert_eq!(value, Value::Boolean(true), "{script}");
}
