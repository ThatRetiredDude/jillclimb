//! Interrupt real bulk writes at every host grant check.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Capability, CompileOptions, ExecutionError, ExtensionHost, Fault, Host, Policy, Program, Realm,
    SharedId, SharedMemory, Value, compile,
};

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
            a: program("var a = new SharedArrayBuffer(16); a"),
            b: program("var b = new SharedArrayBuffer(16); b"),
            setup: program(
                "
                var all = new Uint8Array(a), dst = new Uint8Array(a, 6, 4);
                all.set([1,2,3,4,189,6,5,6,7,8,9,4,3,2,1,189]);
            ",
            ),
            inspect: program(
                "
                var left = new DataView(a), right = new DataView(b);
                left.getUint32(0) === 0x01020304 && left.getUint16(4) === 0xbd06
                && left.getUint16(10) === 0x0904 && left.getUint32(12) === 0x030201bd
                && right.getUint32(0) === 0 && right.getUint32(4) === 0
                && right.getUint32(8) === 0 && right.getUint32(12) === 0
                    ? left.getUint32(6) : -1
            ",
            ),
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
        let shared = SharedMemory::new(&mut words, 16, None).unwrap();
        let other = SharedMemory::new(&mut others, 16, None).unwrap();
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
        ("dst.setFromHex('01020304')", FORWARD),
        ("dst.setFromBase64('AQIDBA==')", FORWARD),
        ("dst.set(new Uint8Array(a, 0, 4))", FORWARD),
        (
            "new Uint16Array(a, 6, 2).set(new Uint8Array(a, 6, 2))",
            &[0x0506_0708, 0x0500_0708, 0x0500_0600],
        ),
        (
            "all.copyWithin(6, 5, 9)",
            &[
                0x0506_0708,
                0x0506_0707,
                0x0506_0607,
                0x0505_0607,
                0x0605_0607,
            ],
        ),
        (
            "all.copyWithin(6, 7, 11)",
            &[
                0x0506_0708,
                0x0606_0708,
                0x0607_0708,
                0x0607_0808,
                0x0607_0809,
            ],
        ),
        (
            "dst.reverse()",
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
        let op = program(&format!("try {{ {code}; true; }} catch (e) {{ false; }}"));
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
