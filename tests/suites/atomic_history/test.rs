//! Two agents change overlapping bytes of the same shared word.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::fmt::Write;
use std::path::Path;
use std::pin::pin;
use std::sync::Barrier;
use std::sync::atomic::AtomicU64;
use std::task::{Context, Waker};
use std::thread;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, Policy, Program, Realm, SharedId, SharedMemory, Value, compile,
};
use jillclimb_shared_probe::{Action, Probe, Purpose};

const SETUP: &str = "var block = new SharedArrayBuffer(8), b = new Uint8Array(block),
    h = new Uint16Array(block), w = new Uint32Array(block), q = new BigUint64Array(block); block";

#[derive(Debug)]
struct Case {
    start: u64,
    byte: usize,
    expected: u16,
    store: u32,
}

impl Case {
    fn new(high: u32, byte: usize) -> Self {
        // The second increment carries into the upper half. All narrower
        // writes overlap that half and preserve the count in the lower one.
        let start = (u64::from(high) << 32) | 0xffff_fffe;
        let mut bytes = start.to_le_bytes();
        bytes[byte] ^= 255;
        let i = byte & !1;
        Self {
            start,
            byte,
            expected: u16::from_le_bytes([bytes[i], bytes[i + 1]]),
            store: high.rotate_right(9) ^ 0x8051_ca09,
        }
    }

    fn programs(&self) -> [Program<Vec<u8>>; 2] {
        let half = self.byte / 2;
        let left = format!(
            "[Atomics.add(q,0,true), Atomics.xor(b,{},255),
              Atomics.compareExchange(h,{half},{},{}), Atomics.load(q,0)].join(',')",
            self.byte, self.expected, !self.expected
        );
        let right = format!(
            "[Atomics.add(q,0,true), w[1]={}, Atomics.sub(h,{half},3),
              Atomics.load(q,0)].join(',')",
            self.store
        );
        [script(&left), script(&right)]
    }

    // One schedule bit per step chooses which agent runs its next operation.
    // Use a byte array so the model need not reproduce the runtime's masks.
    fn serial(&self, schedule: u8) -> History {
        let mut bytes = self.start.to_le_bytes();
        let mut steps = [0; 2];
        let mut results = [[0; 4]; 2];
        for bit in 0..8 {
            let who = usize::from((schedule >> bit) & 1);
            let step = steps[who];
            let old = u64::from_le_bytes(bytes);
            results[who][step] = match step {
                0 => {
                    bytes = old.wrapping_add(1).to_le_bytes();
                    old
                }
                1 if who == 0 => {
                    let previous = bytes[self.byte];
                    bytes[self.byte] ^= 255;
                    u64::from(previous)
                }
                1 => {
                    bytes[4..].copy_from_slice(&self.store.to_le_bytes());
                    u64::from(self.store)
                }
                2 => {
                    let i = self.byte & !1;
                    let half = u16::from_le_bytes([bytes[i], bytes[i + 1]]);
                    if who == 1 {
                        bytes[i..i + 2].copy_from_slice(&half.wrapping_sub(3).to_le_bytes());
                    } else if half == self.expected {
                        bytes[i..i + 2].copy_from_slice(&(!half).to_le_bytes());
                    }
                    u64::from(half)
                }
                3 => old,
                _ => unreachable!(),
            };
            steps[who] += 1;
        }
        History {
            results,
            last: u64::from_le_bytes(bytes),
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
struct History {
    results: [[u64; 4]; 2],
    last: u64,
}

fn script(source: &str) -> Program<Vec<u8>> {
    run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap()
}

fn numbers<const N: usize>(realm: &Realm<'_, Probe<'_>>, value: Value) -> [u64; N] {
    let Value::String(id) = value else {
        panic!("expected a trace")
    };
    let trace = realm
        .with_string(id, |units| String::from_utf16(units).unwrap())
        .unwrap();
    let mut numbers = trace.split(',');
    let result = std::array::from_fn(|_| numbers.next().unwrap().parse().unwrap());
    assert_eq!(numbers.next(), None);
    result
}

fn race(case: &Case, policy: &Policy, second_key: u64) -> History {
    let setup = script(SETUP);
    let init = script(&format!("w[0]=4294967294; w[1]={}", case.start >> 32));
    let mut a = [AtomicU64::new(0)];
    let mut b = [AtomicU64::new(0)];
    let first = SharedMemory::new(&mut a, 8, None).unwrap();
    let second = SharedMemory::new(&mut b, 8, None).unwrap();
    let hosts = [Probe::new(&first, &second), Probe::new(&first, &second)];
    let realms = hosts.each_ref().map(|host| Realm::new(host, policy));
    for (i, key) in [0, second_key].into_iter().enumerate() {
        let Some(buffer) = run(realms[i].execute_object(&setup)).unwrap() else {
            panic!("expected shared buffer")
        };
        jillclimb_host::run(realms[i].bind_shared(buffer, SharedId::new(key))).unwrap();
        run(realms[i].execute(&init)).unwrap();
        hosts[i].arm(Purpose::BigInt, Action::Pause);
    }
    let [left, right] = case.programs();
    let mut tasks = [
        pin!(realms[0].execute(&left)),
        pin!(realms[1].execute(&right)),
    ];
    // Both loads must sample the initial value before either can commit.
    for task in &mut tasks {
        let mut cx = Context::from_waker(Waker::noop());
        assert!(task.as_mut().poll(&mut cx).is_pending());
    }
    let gate = Barrier::new(2);
    let values = thread::scope(|scope| {
        let handles = tasks.map(|task| {
            let gate = &gate;
            thread::Builder::new()
                .stack_size(128 * 1024)
                .spawn_scoped(scope, move || {
                    gate.wait();
                    run(task).unwrap()
                })
                .unwrap()
        });
        handles.map(|handle| handle.join().unwrap())
    });
    let result = run(realms[0].execute(&script("w.join(',')"))).unwrap();
    let [lo, hi] = numbers(&realms[0], result);
    assert!(u32::try_from(lo).is_ok() && u32::try_from(hi).is_ok());
    History {
        results: std::array::from_fn(|i| numbers(&realms[i], values[i])),
        last: (hi << 32) | lo,
    }
}

/// Every observed result and final byte must agree with one of the 70
/// interleavings. Ordinary writes here also follow jillclimb's stronger
/// ordering guarantee. A disjoint store must fail that shared history check.
#[test]
fn overlapping_histories() {
    let mut history = String::from("high\tschedule\tvalues\tlast\n");
    let mut trials = String::from("high\tpolicy\tshared\tseparate\n");
    let mut seed = 0x5e31_bda9_u32;
    for high in [0, 0x7fff_ffff, 0x8000_0000, u32::MAX]
        .into_iter()
        .chain((0..4).map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            seed
        }))
    {
        let case = Case::new(high, 4 + (high as usize % 4));
        let mut possible = Vec::new();
        for schedule in 0..=u8::MAX {
            if schedule.count_ones() == 4 {
                let record = case.serial(schedule);
                writeln!(
                    history,
                    "{high}\t{schedule}\t{:?}\t{}",
                    record.results, record.last
                )
                .unwrap();
                possible.push(record);
            }
        }
        assert_eq!(possible.len(), 70);
        for (name, policy) in [
            ("default", Policy::default()),
            ("permissive", Policy::permissive()),
        ] {
            let shared = race(&case, &policy, 1);
            assert!(possible.contains(&shared), "{case:?} {shared:?}");
            let separate = race(&case, &policy, 2);
            assert_eq!(separate.results[0], case.serial(0xf0).results[0]);
            assert_eq!(separate.results[1], case.serial(0x0f).results[1]);
            assert_eq!(separate.last, separate.results[0][3]);
            assert!(!possible.contains(&separate), "{case:?} {separate:?}");
            writeln!(trials, "{high}\t{name}\t{shared:?}\t{separate:?}").unwrap();
        }
    }
    if let Some(dir) = std::env::var_os("TEST_UNDECLARED_OUTPUTS_DIR") {
        std::fs::write(Path::new(&dir).join("orders.tsv"), history).unwrap();
        std::fs::write(Path::new(&dir).join("observed.tsv"), trials).unwrap();
    }
}
