//! Changing retained-code views through the public execution API.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::sync::{Arc, Mutex};

use jillclimb::{
    CompileOptions, ExecutionError, ExtensionHost, Fault, Host, Limit, Policy, Pristine, Realm,
    Resource, ValueHandle, compile,
};
use jillclimb_host::{Local, run};

macro_rules! storage {
    (ProgramBuffer, $request:ident, $ty:ty) => {
        storage!(@probe Table, ProgramBuffer, $request, $ty);
    };
    (BytecodeBuffer, $request:ident, $ty:ty) => {
        storage!(@probe Image, BytecodeBuffer, $request, $ty);
    };
    (@probe $kind:ident, $buffer:ident, $request:ident, $ty:ty) => {
        type $buffer = Buffer<$ty>;
        async fn $request(&self, count: usize) -> Result<Self::$buffer, Self::Error> {
            Ok(Buffer {
                data: jillclimb_host::storage(count + 1)?,
                reads: Arc::clone(&self.reads),
                kind: Kind::$kind,
            })
        }
    };
    ($buffer:ident, $request:ident, $ty:ty) => {
        jillclimb_host::implement_storage!($buffer, $request, $ty);
    };
}

#[derive(Default)]
struct Probe {
    reads: Arc<Mutex<Reads>>,
}

jillclimb_host::implement_storage!(Probe => storage);
impl ExtensionHost for Probe {}

impl Host for Probe {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        false
    }
}

#[derive(Default, Clone, Copy, Debug)]
struct Reads {
    count: usize,
    change: usize,
    extend: bool,
    changed: Option<Kind>,
}

#[derive(Clone, Copy, Debug)]
enum Kind {
    Table,
    Image,
}

struct Buffer<T> {
    data: Vec<T>,
    reads: Arc<Mutex<Reads>>,
    kind: Kind,
}

impl<T> AsRef<[T]> for Buffer<T> {
    fn as_ref(&self) -> &[T] {
        let mut state = self.reads.lock().unwrap();
        state.count += 1;
        let mut len = self.data.len() - 1;
        if state.count == state.change {
            state.changed = Some(self.kind);
            len = if state.extend {
                self.data.len()
            } else {
                len - 1
            };
        }
        &self.data[..len]
    }
}

impl<T> AsMut<[T]> for Buffer<T> {
    fn as_mut(&mut self) -> &mut [T] {
        let len = self.data.len() - 1;
        &mut self.data[..len]
    }
}

/// A single changed view during a strict transfer between retained programs
/// faults even when only an unused table slot is missing. The dirty realm
/// releases the retained code and a fresh realm can run the same programs.
#[test]
fn every_retained_read_checks_the_complete_extent() {
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Frames, Limit::Finite(1));
        let code = [
            include_str!("retained_cases/every_retained_read_checks_the_complete_extent.js"),
            include_str!("retained_cases/every_retained_read_checks_the_complete_extent_2.js"),
            include_str!("retained_cases/every_retained_read_checks_the_complete_extent_3.js"),
        ]
        .map(|source| run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap());
        let host = Probe::default();
        let pristine = run(Pristine::new(&host, &policy)).unwrap();
        let baseline = Arc::strong_count(&host.reads);
        let trial = |change, extend| {
            let realm = Realm::from_template(&host, &policy, &pristine);
            let Some(caller) = run(realm.execute_object(&code[0])).unwrap() else {
                panic!("expected a function")
            };
            let callee = run(realm.execute_value(&code[1])).unwrap();
            run(realm.execute(&code[2])).unwrap();
            *host.reads.lock().unwrap() = Reads {
                change,
                extend,
                ..Reads::default()
            };
            let result = run(realm.call(caller, ValueHandle::Undefined, &[callee]));
            let reads = core::mem::take(&mut *host.reads.lock().unwrap());
            if change == 0 {
                assert_eq!(result.unwrap(), ValueHandle::Number(7.0));
            } else {
                assert!(
                    matches!(result, Err(ExecutionError::Fault(Fault::Capacity))),
                    "{reads:?} gave {result:?}"
                );
                assert_eq!(Arc::strong_count(&host.reads), baseline);
                assert!(matches!(
                    run(realm.run_next_job()),
                    Err(ExecutionError::Fault(Fault::InvalidState))
                ));
            }
            reads
        };
        let count = trial(0, false).count;
        for extend in [false, true] {
            let mut table = false;
            let mut image = false;
            for change in 1..=count {
                match trial(change, extend).changed {
                    Some(Kind::Table) => table = true,
                    Some(Kind::Image) => image = true,
                    None => panic!("missed retained read {change}"),
                }
            }
            assert!(table && image);
        }
        trial(0, false);
    }
}
