//! Interrupt real bulk writes at every host grant check.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use jillclimb::{
    Capability, CompileOptions, ExecutionError, ExtensionHost, Fault, Host, Policy, Program, Realm,
    SharedId, SharedMemory, Value, compile,
};
use jillclimb_host::{Local, run};

macro_rules! storage {
    (BufferBytes, buffer_bytes, $element:ty) => {
        jillclimb_host::implement_storage!(BufferBytes, buffer_bytes, $element);
        fn shared_memory(&self, key: SharedId) -> Option<&SharedMemory<'_>> {
            let attempt = self.next.fetch_add(1, Ordering::SeqCst);
            if attempt >= self.interrupt.load(Ordering::SeqCst) {
                match self.action {
                    Action::Cancel => {}
                    Action::Revoke => return None,
                    Action::Retarget => return Some(self.other),
                }
            }
            match key.index() {
                0 => Some(self.shared),
                1 => Some(self.other),
                _ => None,
            }
        }
    };
    ($buffer:ident, $request:ident, $element:ty) => {
        jillclimb_host::implement_storage!($buffer, $request, $element);
    };
}

static BLOCKS: jillclimb::SharedBlocks = jillclimb::SharedBlocks::new();

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Action {
    Cancel,
    Revoke,
    Retarget,
}

struct Schedule<'a> {
    shared: &'a SharedMemory<'a>,
    other: &'a SharedMemory<'a>,
    next: AtomicUsize,
    interrupt: AtomicUsize,
    action: Action,
}

impl Host for Schedule<'_> {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        self.action == Action::Cancel
            && self.next.load(Ordering::SeqCst) > self.interrupt.load(Ordering::SeqCst)
    }
}

impl ExtensionHost for Schedule<'_> {}
jillclimb_host::implement_storage!(Schedule<'_> => storage);

struct Trace {
    a: Program<Vec<u8>>,
    b: Program<Vec<u8>>,
    setup: Program<Vec<u8>>,
    inspect: Program<Vec<u8>>,
}

impl Trace {
    fn new() -> Self {
        Self {
            a: program(include_str!("cases/new.js")),
            b: program(include_str!("cases/new_2.js")),
            setup: program(include_str!("cases/new_3.js")),
            inspect: program(include_str!("cases/new_4.js")),
        }
    }

    fn run(
        &self,
        op: &Program<Vec<u8>>,
        policy: &Policy,
        action: Action,
        stop_at: Option<usize>,
    ) -> (usize, Value) {
        let mut words = [const { AtomicU64::new(0) }; 2];
        let mut others = [const { AtomicU64::new(0) }; 2];
        let shared = SharedMemory::new(&BLOCKS, &mut words, 16, None).unwrap();
        let other = SharedMemory::new(&BLOCKS, &mut others, 16, None).unwrap();
        let host = Schedule {
            shared: &shared,
            other: &other,
            action,
            next: AtomicUsize::new(0),
            interrupt: AtomicUsize::new(usize::MAX),
        };
        let writer = Realm::new(&host, policy);
        bind(&writer, &self.a, 0);
        run(writer.execute(&self.setup)).unwrap();
        host.next.store(0, Ordering::SeqCst);
        if let Some(stop) = stop_at {
            host.interrupt.store(stop, Ordering::SeqCst);
        }
        let result = run(writer.execute(op));
        let attempts = host.next.load(Ordering::SeqCst);
        if stop_at.is_none() {
            assert_eq!(result.unwrap(), Value::Boolean(true));
        } else {
            let fault = result.unwrap_err();
            match action {
                Action::Cancel => assert!(matches!(fault, ExecutionError::Fault(Fault::Cancelled))),
                Action::Revoke | Action::Retarget => assert!(matches!(
                    fault,
                    ExecutionError::Fault(Fault::MissingCapability(Capability::SharedMemory))
                )),
            }
        }
        drop(writer);
        host.interrupt.store(usize::MAX, Ordering::SeqCst);
        let reader = Realm::new(&host, policy);
        bind(&reader, &self.a, 0);
        bind(&reader, &self.b, 1);
        (attempts, run(reader.execute(&self.inspect)).unwrap())
    }
}

fn program(source: &str) -> Program<Vec<u8>> {
    run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap()
}

fn bind(realm: &Realm<'_, Schedule<'_>>, init: &Program<Vec<u8>>, key: u64) {
    let Some(buffer) = run(realm.execute_object(init)).unwrap() else {
        panic!("expected buffer")
    };
    jillclimb_host::run(realm.bind_shared(buffer, SharedId::new(key))).unwrap();
}

/// Only a prefix in the specified event order survives an interruption.
/// Revoking or retargeting a grant must never write into a different block.
#[test]
fn ordered_publication() {
    const FORWARD: &[u32] = &[
        0x0506_0708,
        0x0106_0708,
        0x0102_0708,
        0x0102_0308,
        0x0102_0304,
    ];
    let trace = Trace::new();
    let cases: [(&str, &[u32]); 7] = [
        (include_str!("cases/ordered_publication.js"), FORWARD),
        (include_str!("cases/ordered_publication_2.js"), FORWARD),
        (include_str!("cases/ordered_publication_3.js"), FORWARD),
        (
            include_str!("cases/ordered_publication_4.js"),
            &[0x0506_0708, 0x0500_0708, 0x0500_0600],
        ),
        (
            include_str!("cases/ordered_publication_5.js"),
            &[
                0x0506_0708,
                0x0506_0707,
                0x0506_0607,
                0x0505_0607,
                0x0605_0607,
            ],
        ),
        (
            include_str!("cases/ordered_publication_6.js"),
            &[
                0x0506_0708,
                0x0606_0708,
                0x0607_0708,
                0x0607_0808,
                0x0607_0809,
            ],
        ),
        (
            include_str!("cases/ordered_publication_7.js"),
            &[
                0x0506_0708,
                0x0806_0708,
                0x0806_0705,
                0x0807_0705,
                0x0807_0605,
            ],
        ),
    ];
    for (code, states) in cases {
        let op = program(&format!(
            include_str!("cases/ordered_publication.js.in"),
            code = code
        ));
        let expected: Vec<_> = states
            .iter()
            .copied()
            .map(|v| Value::Number(f64::from(v)))
            .collect();
        for policy in [Policy::default(), Policy::permissive()] {
            let (attempts, complete) = trace.run(&op, &policy, Action::Cancel, None);
            for action in [Action::Cancel, Action::Revoke, Action::Retarget] {
                let mut actual = Vec::new();
                for stop in 0..attempts {
                    actual.push(trace.run(&op, &policy, action, Some(stop)).1);
                }
                actual.push(complete);
                actual.dedup();
                assert_eq!(actual, expected, "{code}, {action:?}");
            }
            eprintln!(
                "{code}, {attempts} interruption points, {} distinct states",
                states.len()
            );
        }
    }
}
