//! Independent public API probes for cancellation from host scratch destructors.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use jillclimb::{
    CompileError, CompileOptions, ExecutionError, Fault, Host, Policy, Realm, compile, parse,
};
use jillclimb_host::{Local, run};

macro_rules! storage {
    ($name:ident, $method:ident, $entry:ty) => {
        type $name = Scratch<$entry>;
        async fn $method(&self, count: usize) -> Result<Self::$name, Self::Error> {
            let cancel = (self.target == stringify!($method)).then(|| Arc::clone(&self.cancelled));
            Ok(Scratch {
                slots: jillclimb_host::storage(count)?,
                cancel,
            })
        }
    };
}

struct Trigger {
    target: &'static str,
    cancelled: Arc<AtomicBool>,
}

impl Trigger {
    fn new(target: &'static str) -> Self {
        Self {
            target,
            cancelled: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl Host for Trigger {
    type Error = TryReserveError;
    fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }
}

impl jillclimb::ExtensionHost for Trigger {}

jillclimb_host::implement_storage!(Trigger => storage);

struct Scratch<T> {
    slots: Vec<T>,
    cancel: Option<Arc<AtomicBool>>,
}

impl<T> AsRef<[T]> for Scratch<T> {
    fn as_ref(&self) -> &[T] {
        &self.slots
    }
}

impl<T> AsMut<[T]> for Scratch<T> {
    fn as_mut(&mut self) -> &mut [T] {
        &mut self.slots
    }
}

impl<T> Drop for Scratch<T> {
    fn drop(&mut self) {
        if let Some(flag) = self.cancel.as_ref() {
            flag.store(true, Ordering::Relaxed);
        }
    }
}

/// Terminal cancellation must survive scratch cleanup in both public entry
/// points, including malformed source and exceptional completion.
#[test]
fn cancellation_from_scratch_drop() {
    let options = CompileOptions::default();
    let mut misses = Vec::new();
    for policy in [Policy::default(), Policy::permissive()] {
        for (source, target) in [
            (
                include_str!("cases/cancellation_from_scratch_drop.raw.js"),
                "parse_frames",
            ),
            (
                include_str!("cases/cancellation_from_scratch_drop.raw.js"),
                "parse_nodes",
            ),
            (
                include_str!("cases/cancellation_from_scratch_drop.raw.js"),
                "lower_frames",
            ),
            (
                include_str!("cases/cancellation_from_scratch_drop_2.raw.js"),
                "parse_frames",
            ),
            (
                include_str!("cases/cancellation_from_scratch_drop_2.raw.js"),
                "parse_nodes",
            ),
            (
                include_str!("cases/cancellation_from_scratch_drop_3.raw.js"),
                "regexp_pattern",
            ),
        ] {
            let host = Trigger::new(target);
            let result = run(compile(&host, source, options, &policy));
            assert!(host.cancelled(), "{source:?} {target} did not drop");
            if !matches!(result, Err(CompileError::Fault(Fault::Cancelled))) {
                misses.push(format!(
                    "compile {source:?} {target} {:?}",
                    result.as_ref().err()
                ));
            }
            if source.starts_with(['(', '/']) {
                let host = Trigger::new(target);
                let result = run(parse(&host, source, options, &policy));
                assert!(host.cancelled(), "{source:?} {target} did not drop");
                if !matches!(result, Err(CompileError::Fault(Fault::Cancelled))) {
                    misses.push(format!(
                        "parse {source:?} {target} {:?}",
                        result.as_ref().err()
                    ));
                }
            }
        }
        for source in [
            include_str!("cases/cancellation_from_scratch_drop_4.js"),
            include_str!("cases/cancellation_from_scratch_drop_5.js"),
        ] {
            let compile_future = compile(&Local, source, options, &policy);
            eprintln!("Local compile future size {}", size_of_val(&compile_future));
            let program = run(compile_future).unwrap();
            let realm = Realm::new(&Local, &policy);
            eprintln!(
                "Local execute future size {}",
                size_of_val(&realm.execute(&program))
            );
            let host = Trigger::new("registers");
            let realm = Realm::new(&host, &policy);
            let result = run(realm.execute(&program));
            assert!(host.cancelled());
            if !matches!(result, Err(ExecutionError::Fault(Fault::Cancelled))) {
                misses.push(format!("execute {source:?} registers {result:?}"));
            }
        }
    }
    assert!(misses.is_empty(), "{misses:#?}");
}
