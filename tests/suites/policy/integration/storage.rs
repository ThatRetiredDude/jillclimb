//! Replay host storage requests from real public API operations. Each
//! request and growth is tested in isolation using the same workload.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::future::{Future, poll_fn};
use std::io;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CacheError, CompileError, CompileOptions, ExecutionError, ExtensionHost, ExtensionId, Fault,
    Host, HostBinding, OwnValue, Policy, Pristine, Program, Realm, Resource, SnapshotError, Value,
    compile, export_cache, import_cache,
};
use jillclimb_snapshot_examples::{Encoding, Output};

macro_rules! storage {
    ($buffer:ident, $request:ident, $element:ty) => {
        type $buffer = Buffer<$element>;
        async fn $request(&self, count: usize) -> io::Result<Self::$buffer> {
            self.request(stringify!($request), count).await
        }
    };
}

const MODES: [Mode; 10] = [
    Mode::Refuse,
    Mode::Short,
    Mode::Long,
    Mode::Disjoint,
    Mode::Resume,
    Mode::Drop,
    Mode::CancelPending,
    Mode::CancelReady,
    Mode::CancelRead,
    Mode::CancelWrite,
];

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    #[default]
    Exact,
    Refuse,
    Short,
    Long,
    Disjoint,
    Resume,
    Drop,
    CancelPending,
    CancelReady,
    CancelRead,
    CancelWrite,
    ShrinkThenCancel,
    ShrinkAndCancel,
}

#[derive(Default)]
struct Probe {
    live: Arc<AtomicUsize>,
    cancelled: Arc<AtomicBool>,
    clock: jillclimb_host::ManualClock,
    trace: Mutex<Vec<(&'static str, usize)>>,
    target: usize,
    mode: Mode,
    short_job_link: usize,
    heap_read: Arc<HeapRead>,
}

impl Probe {
    fn new(target: usize, mode: Mode) -> Self {
        Self {
            target,
            mode,
            ..Self::default()
        }
    }

    async fn request<T>(&self, name: &'static str, count: usize) -> io::Result<Buffer<T>>
    where
        T: Default,
    {
        assert!(
            !self.cancelled.load(Relaxed),
            "host called after cancellation"
        );
        let index = {
            let mut trace = self.trace.lock().unwrap();
            let index = trace.len();
            trace.push((name, count));
            index
        };
        let mode = if index == self.target {
            self.mode
        } else {
            Mode::Exact
        };
        if mode == Mode::Refuse {
            return Err(io::ErrorKind::OutOfMemory.into());
        }
        let exposed = match mode {
            Mode::Short => count.checked_sub(1).unwrap_or(1),
            Mode::Long => count + 1,
            _ => count,
        };
        let data = jillclimb_host::storage(exposed).map_err(io::Error::other)?;
        let other = if mode == Mode::Disjoint {
            jillclimb_host::storage(exposed.max(1)).map_err(io::Error::other)?
        } else {
            Vec::new()
        };
        self.live.fetch_add(1, Relaxed);
        if name == "job_buffer" {
            self.heap_read.remaining.store(self.short_job_link, Relaxed);
        }
        let buffer = Buffer {
            live: Arc::clone(&self.live),
            cancelled: Arc::clone(&self.cancelled),
            heap_read: (name == "heap_slots").then(|| Arc::clone(&self.heap_read)),
            mode,
            admitted: false,
            data,
            other,
        };
        if matches!(mode, Mode::Resume | Mode::Drop | Mode::CancelPending) {
            let mut first = true;
            poll_fn(|cx| {
                assert!(
                    !self.cancelled.load(Relaxed),
                    "host poll after cancellation"
                );
                if first {
                    first = false;
                    cx.waker().wake_by_ref();
                    Poll::Pending
                } else {
                    Poll::Ready(())
                }
            })
            .await;
        }
        if mode == Mode::CancelReady {
            self.cancelled.store(true, Relaxed);
        }
        Ok(buffer)
    }

    fn drive<F>(&self, future: F, suspended: impl FnOnce()) -> Option<F::Output>
    where
        F: Future,
    {
        let mut cx = Context::from_waker(Waker::noop());
        let mut pinned = pin!(future);
        let initial = pinned.as_mut().poll(&mut cx);
        if !matches!(self.mode, Mode::Resume | Mode::Drop | Mode::CancelPending) {
            let Poll::Ready(output) = initial else {
                panic!("unexpected pending")
            };
            return Some(output);
        }
        assert!(initial.is_pending());
        suspended();
        if self.mode == Mode::Drop {
            return None;
        }
        if self.mode == Mode::CancelPending {
            self.cancelled.store(true, Relaxed);
        }
        let Poll::Ready(output) = pinned.as_mut().poll(&mut cx) else {
            panic!("stuck pending")
        };
        Some(output)
    }

    fn verify(&self, result: Trial, baseline: &[(&str, usize)]) {
        let ok = match (&result, self.mode) {
            (Some(Err(Fault::Host(error))), Mode::Refuse) => {
                error.kind() == io::ErrorKind::OutOfMemory
            }
            (None, Mode::Drop)
            | (Some(Ok(())), Mode::Resume)
            | (Some(Err(Fault::Capacity)), Mode::Short | Mode::Long | Mode::Disjoint)
            | (
                Some(Err(Fault::Cancelled)),
                Mode::CancelPending | Mode::CancelReady | Mode::CancelRead | Mode::CancelWrite,
            ) => true,
            _ => false,
        };
        assert!(
            ok,
            "{:?} {:?} at {} returned {:?}",
            baseline[self.target], self.mode, self.target, result
        );
        let length = if self.mode == Mode::Resume {
            baseline.len()
        } else {
            self.target + 1
        };
        assert_eq!(self.trace.lock().unwrap().as_slice(), &baseline[..length]);
    }
}

#[derive(Default)]
struct HeapRead {
    remaining: AtomicUsize,
    cancel: AtomicBool,
}

struct Buffer<T> {
    live: Arc<AtomicUsize>,
    cancelled: Arc<AtomicBool>,
    heap_read: Option<Arc<HeapRead>>,
    data: Vec<T>,
    other: Vec<T>,
    mode: Mode,
    admitted: bool,
}

impl<T> Drop for Buffer<T> {
    fn drop(&mut self) {
        self.live.fetch_sub(1, Relaxed);
        if self.mode == Mode::ShrinkThenCancel {
            self.cancelled.store(true, Relaxed);
        }
    }
}

impl<T> AsRef<[T]> for Buffer<T> {
    fn as_ref(&self) -> &[T] {
        if self.mode == Mode::CancelRead {
            self.cancelled.store(true, Relaxed);
        }
        if let Some(read) = &self.heap_read
            && read
                .remaining
                .fetch_update(Relaxed, Relaxed, |n| n.checked_sub(1))
                == Ok(1)
        {
            if read.cancel.load(Relaxed) {
                self.cancelled.store(true, Relaxed);
                return &self.data;
            }
            return &self.data[..self.data.len() - 1];
        }
        &self.data
    }
}

impl<T> AsMut<[T]> for Buffer<T> {
    fn as_mut(&mut self) -> &mut [T] {
        if self.mode == Mode::CancelWrite {
            self.cancelled.store(true, Relaxed);
        }
        if matches!(self.mode, Mode::ShrinkThenCancel | Mode::ShrinkAndCancel) {
            if self.admitted {
                if self.mode == Mode::ShrinkAndCancel {
                    self.cancelled.store(true, Relaxed);
                }
                let end = self.data.len() - 1;
                return &mut self.data[..end];
            }
            self.admitted = true;
        }
        if self.mode == Mode::Disjoint {
            &mut self.other
        } else {
            &mut self.data
        }
    }
}

impl jillclimb_interpreter::StringCompilationHost for Probe {
    type Compilation = jillclimb_host::ScriptGrant;

    fn string_compilation(&self) -> &Self::Compilation {
        Self::Compilation::select(true)
    }
}

impl Host for Probe {
    type Error = io::Error;

    fn cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
    }
}

impl jillclimb_interpreter::ClockHost<io::Error> for Probe {
    type Clock = jillclimb_host::ManualClock;

    fn clock(&self) -> &Self::Clock {
        &self.clock
    }
}

jillclimb_host::implement_storage!(Probe => storage; clock, scripts);
impl ExtensionHost for Probe {}

type Trial = Option<Result<(), Fault<io::Error>>>;

fn exercise(preset: &str, label: &str, purposes: &[&str], trial: impl Fn(&Probe) -> Trial) {
    let probe = Probe::default();
    trial(&probe).unwrap().unwrap();
    assert_eq!(probe.live.load(Relaxed), 0);
    let trace = probe.trace.into_inner().unwrap();
    for &required in purposes {
        assert!(
            trace.iter().any(|(name, _)| *name == required),
            "{label} missed {required} in {trace:?}"
        );
    }
    for target in 0..trace.len() {
        for mode in MODES {
            let mut probe = Probe::new(target, mode);
            let result = trial(&probe);
            probe.verify(result, &trace);
            assert_eq!(probe.live.load(Relaxed), 0);
            probe.cancelled.store(false, Relaxed);
            probe.mode = Mode::Exact;
            probe.trace.get_mut().unwrap().clear();
            trial(&probe).unwrap().unwrap();
            assert_eq!(probe.live.load(Relaxed), 0);
            assert_eq!(probe.trace.into_inner().unwrap(), trace);
        }
    }
    if let Some(dir) = std::env::var_os("TEST_UNDECLARED_OUTPUTS_DIR") {
        let path = std::path::Path::new(&dir).join(format!("{preset}-{label}.txt"));
        std::fs::write(
            path,
            format!(
                "{} requests, {} trials and retries\n{trace:?}\n",
                trace.len(),
                trace.len() * MODES.len()
            ),
        )
        .unwrap();
    }
}

fn presets() -> [(&'static str, Policy); 2] {
    [
        ("default", Policy::default()),
        ("permissive", Policy::permissive()),
    ]
}

/// Both compilation and cache import release every partial program,
/// syntax tree and control-flow verification table after interruption.
#[test]
fn code_storage() {
    let options = CompileOptions::default();
    let source = "function test(v) { while(v>1) { let next=v-1; v=next; } return /a+/.test('a') && v===1; } test(3)";
    for (preset, policy) in presets() {
        let code = run(compile(&Local, source, options, &policy)).unwrap();
        let template = run(Pristine::new(&Local, &policy)).unwrap();
        let verify = |program: &Program<Buffer<u8>>| {
            assert_eq!(program.byte_len(), code.byte_len());
            let realm = Realm::from_template(&Local, &policy, &template);
            assert_eq!(run(realm.execute(program)).unwrap(), Value::Boolean(true));
        };
        exercise(
            preset,
            "compile",
            &[
                "parse_frames",
                "parse_nodes",
                "regexp_pattern",
                "lower_frames",
                "bytecode_buffer",
                "verification_slots",
            ],
            |host| {
                host.drive(compile(host, source, options, &policy), || {})
                    .map(|r| match r {
                        Ok(program) => {
                            verify(&program);
                            Ok(())
                        }
                        Err(CompileError::Fault(error)) => Err(error),
                        Err(error) => panic!("{error:?}"),
                    })
            },
        );
        exercise(
            preset,
            "cache",
            &["bytecode_buffer", "verification_slots"],
            |host| {
                let mut input = export_cache(&code);
                host.drive(
                    import_cache(host, source, options, &policy, &mut input),
                    || {},
                )
                .map(|r| match r {
                    Ok(program) => {
                        verify(&program);
                        Ok(())
                    }
                    Err(CacheError::Fault(error)) => Err(error),
                    Err(error) => panic!("{error:?}"),
                })
            },
        );
    }
}

/// Creation and a reusable pristine template have the same obligations
/// for storage failure and cancellation as a realm evaluation.
#[test]
fn initial_storage() {
    for (preset, policy) in presets() {
        exercise(
            preset,
            "pristine",
            &["heap_slots", "string_units"],
            |host| {
                host.drive(Pristine::new(host, &policy), || {})
                    .map(|r| r.map(drop))
            },
        );
    }
}

/// Installing a host binding can initialize the realm and grow string storage.
/// A suspended request excludes reentry and a failed one leaks no storage.
#[test]
fn installation_storage() {
    let name = "𝛼".repeat(8192);
    let key: Vec<_> = name.encode_utf16().collect();
    let binding = HostBinding::Function {
        arity: 1,
        service: ExtensionId::new(3),
    };
    for (preset, policy) in presets() {
        exercise(preset, "install", &["heap_slots", "string_units"], |host| {
            let realm = Realm::new(host, &policy);
            let install = async {
                let parent = pin!(realm.install(None, "hooks", HostBinding::Object)).await?;
                let id = pin!(realm.install(Some(parent), &name, binding)).await?;
                let property = realm.inspect_object(parent, &key)?.unwrap();
                assert_eq!(property.value(), OwnValue::Data(Value::Object(id.id())));
                realm.bind_function(id, None)
            };
            let busy = || {
                assert!(matches!(
                    run(realm.run_next_job()),
                    Err(ExecutionError::Busy)
                ))
            };
            host.drive(install, busy).map(|r| match r {
                Ok(()) => Ok(()),
                Err(ExecutionError::Fault(error)) => Err(error),
                Err(error) => panic!("{error:?}"),
            })
        });
    }
}

/// Direct JSON parsing excludes host grants while suspended. Each
/// interrupted reservation must release its storage under either preset.
#[test]
fn direct_json_storage() {
    for (preset, policy) in presets() {
        exercise(
            preset,
            "parse-json",
            &["heap_slots", "string_units", "json_buffer"],
            |host| {
                let realm = Realm::new(host, &policy);
                let busy = || {
                    assert!(matches!(
                        run(realm.install(None, "hooks", HostBinding::Object)),
                        Err(ExecutionError::Busy)
                    ));
                };
                let parse = realm.parse_json(br#"{"x":7,"nested":[null]}"#);
                host.drive(parse, busy).map(|value| match value {
                    Ok(Value::Object(id)) => {
                        let key = [u16::from(b'x')];
                        let prop = realm.inspect_ordinary(id, &key).unwrap().unwrap();
                        assert_eq!(prop.value(), OwnValue::Data(Value::Number(7.0)));
                        Ok(())
                    }
                    Err(ExecutionError::Fault(error)) => Err(error),
                    other => panic!("{other:?}"),
                })
            },
        );
    }
}

/// A borrowed guest string or integer excludes all other readers and
/// releases the realm when the callback returns.
#[test]
fn inspection_excludes_reentry() {
    for (_, policy) in presets() {
        let code = run(compile(&Local, "-7n", CompileOptions::default(), &policy)).unwrap();
        let host = Probe::default();
        let realm = Realm::new(&host, &policy);
        let Value::BigInt(integer) = run(realm.execute(&code)).unwrap() else {
            panic!("expected an integer");
        };
        let Value::String(text) = run(realm.parse_json(br#""\udfff""#)).unwrap() else {
            panic!("expected a string");
        };
        let Err(ExecutionError::Exception(error)) = run(realm.parse_json(b"{")) else {
            panic!("expected a syntax error");
        };
        let busy = || {
            assert!(matches!(
                realm.with_string(text, |_| ()),
                Err(ExecutionError::Busy)
            ));
            assert!(matches!(
                realm.with_bigint(integer, |_, _| ()),
                Err(ExecutionError::Busy)
            ));
            assert!(matches!(realm.error_kind(error), Err(ExecutionError::Busy)));
            assert!(matches!(
                run(realm.parse_json(b"null")),
                Err(ExecutionError::Busy)
            ));
        };
        realm
            .with_string(text, |units| {
                busy();
                assert_eq!(units, [0xdfff]);
            })
            .unwrap();
        realm
            .with_bigint(integer, |negative, words| {
                busy();
                assert!(negative);
                assert_eq!(words, [7]);
            })
            .unwrap();
        assert_eq!(
            realm.error_kind(error).unwrap(),
            Some(jillclimb_interpreter::ErrorKind::Syntax)
        );
        drop(realm);
        assert_eq!(host.live.load(Relaxed), 0);
    }
}

/// A suspended request holds exclusive access to the realm. Storage
/// faults and cancellation escape guest handlers under either preset.
#[test]
fn execution_storage() {
    let cases: &[(&str, &str, &[&str])] = &[
        (
            "scopes",
            "function f(x=11){ let a=[]; for(let i=0;i<3;i++){a[i]=()=>i+x;} return a[1]()+a[2](); } f()===25",
            &[
                "frames",
                "registers",
                "environment_buffer",
                "program_buffer",
                "bytecode_buffer",
                "heap_slots",
                "string_units",
            ],
        ),
        (
            "compact-percent-range",
            "try {
                const nf = new Intl.NumberFormat('en', {style:'percent', notation:'compact'});
                let order = '';
                const first = { valueOf() { order += 'L'; return -10n; } };
                const last = { valueOf() { order += 'R'; return 20n; } };
                const parts = nf.formatRangeToParts(first, last);
                order === 'LR' &&
                    parts.some(p => p.type === 'minusSign' && p.source === 'startRange') &&
                    parts.some(p => p.type === 'integer' && p.source === 'endRange' && p.value === '2') &&
                    parts.map(p => p.value).join('') === nf.formatRange(-10n, 20n) &&
                    nf.format(10n) === '1K%';
            } catch (e) {
                false;
            }",
            &["bigint_buffer", "string_units", "heap_slots"],
        ),
        (
            "buffers",
            "let buf=new ArrayBuffer(16); let view=new DataView(buf);
          view.setBigInt64(0,-123456789123n); view.getBigInt64(0)===-123456789123n",
            &["buffer_slots", "buffer_bytes", "bigint_buffer"],
        ),
        (
            "bigint-text",
            "try {
                const view = new BigInt64Array(1);
                const wide = Atomics.store(view, 0, '0x1ffffffffffffffff');
                wide === 36893488147419103231n &&
                    Atomics.load(view, 0) === -1n &&
                    BigInt.asIntN(65, '0x10000000000000001') === -18446744073709551615n &&
                    wide > '36893488147419103230' &&
                    !(wide >= '1e2') &&
                    parseInt(-10121n, 2) === -5;
            } catch (e) {
                false;
            }",
            &["buffer_bytes", "bigint_buffer", "string_units"],
        ),
        (
            "collections",
            "let m=new Map(); for(let j=0;j<10;j++){ m.set(j,2*j); } m.get(9)===18 && m.size===10",
            &["collection_buffer"],
        ),
        (
            "collection-diagnostic",
            // Fill the string store with the rejected argument so that
            // publishing the fixed error message requires further growth.
            "let m = new Map(); m.set(m, 9);
             try { m.getOrInsertComputed(m, 'x'.repeat(32768)); false }
             catch (e) { e instanceof TypeError && e.message.includes('non-callable') &&
                         e.message.length < 128 && m.size === 1 && m.get(m) === 9 }",
            &["collection_buffer", "heap_slots", "string_units"],
        ),
        (
            "pending-constructors",
            "const gen = (function*() {}).constructor;
            const task = (async () => {}).constructor;
            const outer = gen.bind(null);
            const inner = task.bind(null);
            let trace = '';
            Object.defineProperty(inner, 'prototype', { get() {
                trace += 'b';
                throw 7;
            }});
            Object.defineProperty(outer, 'prototype', { get() {
                trace += 'a';
                try { Reflect.construct(task, ['return 2'], inner); }
                catch (e) { if (e === 7) trace += 'c'; }
                return false;
            }});
            const f = Reflect.construct(gen, ['n', 'yield n + 1'], outer);
            trace === 'abc' && f(41).next().value === 42 &&
                Object.getPrototypeOf(f) === gen.prototype &&
                Object.getPrototypeOf(f.prototype) === gen.prototype.prototype",
            &[
                "source_buffer",
                "program_buffer",
                "bytecode_buffer",
                "suspensions",
            ],
        ),
        (
            "dynamic",
            "try { eval('let n=21; n*2')===42 } catch(e) { false }",
            &[
                "source_buffer",
                "parse_nodes",
                "parse_frames",
                "lower_frames",
                "bytecode_buffer",
            ],
        ),
        (
            "regexp",
            "try { /(a+|bb)c+/.test('abbc') } catch(e) { false }",
            &["regexp_pattern", "regexp_match"],
        ),
        (
            "diagnostics",
            // The large RHS exercises string storage growth during the
            // failed assignment. Guest handlers must never absorb a fault.
            r"const re = /(x|y)+/g, original = re;
              re.lastIndex = 1;
              let pattern, binding, rhs;
              try { re.compile('\\k<missing>', 'v'); } catch (e) { pattern = e; }
              try { re = rhs = 'x'.repeat(16384); } catch (e) { binding = e; }
              pattern instanceof SyntaxError && pattern.message === 'invalid backreference' &&
                binding instanceof TypeError &&
                binding.message === 'Attempted to assign to readonly property.' &&
                rhs.length === 16384 && original === re && re.lastIndex === 1 &&
                re.exec('-xy')[1] === 'y' && re.lastIndex === 3",
            &[
                "heap_slots",
                "string_units",
                "regexp_pattern",
                "regexp_match",
            ],
        ),
        (
            "json",
            "JSON.stringify(JSON.parse('[0,1,2]'))==='[0,1,2]'",
            &["json_buffer"],
        ),
        // A search preserves the original index. A global match publishes
        // only its final capture and resets the index even on a miss.
        (
            "regexp_symbols",
            r"const rx = /(a|b)+/g;
              rx.lastIndex = -0;
              const hit = '-ab'.search(rx), first = RegExp.$1;
              const miss = '!'.search(rx);
              const kept = Object.is(rx.lastIndex, -0) && RegExp.$1 === first;
              const list = 'ab-ba'.match(rx), empty = '!'.match(rx);
              Object.defineProperty(rx, 'lastIndex', {writable: false});
              let refused = false;
              try { '!'.search(rx); } catch (e) { refused = e instanceof TypeError; }
              hit === 1 && first === 'b' && miss === -1 && kept &&
                list.length === 2 && list[0] === 'ab' && list[1] === 'ba' &&
                empty === null && refused && Object.is(rx.lastIndex, 0) && RegExp.$1 === 'a'",
            &["regexp_pattern", "regexp_match"],
        ),
        (
            "generators",
            "function* make(){ yield 21; return 21; } let g=make(); g.next().value+g.next().value===42",
            &["suspensions"],
        ),
        (
            "forwarded-collation",
            "'use strict';
            try {
                let order = '';
                function compare(source) {
                    const copy = { ...source };
                    const collator = new Intl.Collator('en', {numeric: true});
                    return arguments.length === 32 && copy.ok &&
                        collator.compare(copy.name, arguments[31]) < 0;
                }
                function collect() {
                    const input = {
                        0: {
                            get name() { order += 'L'; return { ...{name:'file2'} }.name; },
                            ok: true
                        },
                        get 31() { order += 'R'; return 'file10'; },
                        length: 32
                    };
                    return Reflect.apply(compare, null, input);
                }
                function forward() { return collect(); }
                forward() && order === 'RL';
            } catch (e) {
                false;
            }",
            &["frames", "registers", "heap_slots", "string_units"],
        ),
    ];
    for (preset, policy) in presets() {
        let owner = Probe::default();
        let template = run(Pristine::new(&owner, &policy)).unwrap();
        for &(label, source, purposes) in cases {
            let code = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            exercise(preset, label, purposes, |host| {
                let realm = Realm::from_template(host, &policy, &template);
                let queued = || {
                    assert!(matches!(
                        run(realm.run_next_job()),
                        Err(ExecutionError::Busy)
                    ))
                };
                host.drive(realm.execute(&code), queued).map(|r| match r {
                    Ok(value) => {
                        assert_eq!(value, Value::Boolean(true), "{label}");
                        Ok(())
                    }
                    Err(ExecutionError::Fault(error)) => Err(error),
                    Err(err) => panic!("{label}: {err:?}"),
                })
            });
        }
        drop(template);
        assert_eq!(owner.live.load(Relaxed), 0);
    }
}

/// Guest jobs incur their own host storage requests after evaluation.
/// Interrupting either phase must release its reservations.
#[test]
fn queued_storage() {
    let setup = "let done; Promise.resolve(3).then(n => { done=new ArrayBuffer(n); });";
    for (preset, policy) in presets() {
        let options = CompileOptions::default();
        let code = run(compile(&Local, setup, options, &policy)).unwrap();
        let check = run(compile(&Local, "done.byteLength", options, &policy)).unwrap();
        let owner = Probe::default();
        let template = run(Pristine::new(&owner, &policy)).unwrap();
        exercise(preset, "jobs", &["job_buffer", "buffer_bytes"], |host| {
            let realm = Realm::from_template(host, &policy, &template);
            let future = async {
                pin!(realm.execute(&code)).await?;
                assert!(pin!(realm.run_next_job()).await?);
                assert!(!pin!(realm.run_next_job()).await?);
                pin!(realm.execute(&check)).await
            };
            let busy = || {
                assert!(matches!(
                    run(realm.run_next_job()),
                    Err(ExecutionError::Busy)
                ))
            };
            host.drive(future, busy).map(|r| match r {
                Ok(value) => {
                    assert_eq!(value, Value::Number(3.0));
                    Ok(())
                }
                Err(ExecutionError::Fault(error)) => Err(error),
                Err(error) => panic!("{error:?}"),
            })
        });
    }
}

/// A short heap view while linking a ready promise or its handler is a
/// storage fault. Restore releases all staging and the checkpoint is reusable.
#[test]
fn restored_job_links() {
    for (_, policy) in presets() {
        let options = CompileOptions::default();
        let setup = run(compile(
            &Local,
            "let done=0; Promise.resolve(1).then(x=>done=x);",
            options,
            &policy,
        ))
        .unwrap();
        let read = run(compile(&Local, "done", options, &policy)).unwrap();
        let owner = Probe::default();
        let live = Realm::new(&owner, &policy);
        run(live.execute(&setup)).unwrap();
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let mut out = Output::new(encoding);
            let saved = live.snapshot(&mut out).unwrap();
            let mut host = Probe::default();
            for index in [1, 2] {
                host.short_job_link = index;
                let error = run(Realm::restore(&host, &policy, &saved, &mut out.input()))
                    .err()
                    .expect("short heap view");
                assert!(
                    matches!(error, SnapshotError::Fault(Fault::Capacity)),
                    "{error:?}"
                );
                assert_eq!(host.live.load(Relaxed), 0);
            }
            host.short_job_link = 0;
            let copy = run(Realm::restore(&host, &policy, &saved, &mut out.input())).unwrap();
            assert!(run(copy.run_next_job()).unwrap());
            assert!(!run(copy.run_next_job()).unwrap());
            assert_eq!(run(copy.execute(&read)).unwrap(), Value::Number(1.0));
        }
    }
}

/// Restore privately stages every decoded store before publication.
/// A failed or abandoned second generator window also releases the first
/// and leaves the original checkpoint reusable.
#[test]
fn restore_storage() {
    let source = "
        let m=new Map(); let buf=new ArrayBuffer(16);
        let a={t:/a+/, n:9999999999n}; m.set(a,buf);
        function* g(x) { yield x; return x; }
        let first=g(a), second=g(buf);
        first.next(); second.next();
        Promise.resolve(a).then(function(x){ x.n += 1n; });";
    for (preset, policy) in presets() {
        let code = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let owner = Probe::default();
        let realm = Realm::new(&owner, &policy);
        run(realm.execute(&code)).unwrap();
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let mut out = Output::new(encoding);
            let cp = realm.snapshot(&mut out).unwrap();
            assert_eq!(cp.budget().used(Resource::Frames), 2);
            exercise(
                preset,
                match encoding {
                    Encoding::Fixed => "fixed",
                    Encoding::Varint => "varint",
                },
                &[
                    "program_buffer",
                    "bytecode_buffer",
                    "bigint_buffer",
                    "buffer_bytes",
                    "collection_buffer",
                    "heap_slots",
                    "environment_buffer",
                    "job_buffer",
                    "suspensions",
                    "verification_slots",
                    "registers",
                ],
                |host| {
                    let mut input = out.input();
                    let result = host.drive(Realm::restore(host, &policy, &cp, &mut input), || {});
                    result.map(|r| match r {
                        Ok(restored) => {
                            let mut replay = Output::new(encoding);
                            let after = restored.snapshot(&mut replay).unwrap();
                            assert_eq!(after.budget().used(Resource::Frames), 2);
                            assert_eq!(out.bytes(), replay.bytes());
                            Ok(())
                        }
                        Err(SnapshotError::Fault(error)) => Err(error),
                        Err(err) => panic!("site {} {:?} {err:?}", host.target, host.mode),
                    })
                },
            );
        }
    }
}

/// Retained code and parked frames recheck scratch after admission. A short
/// view precedes cancellation on release, but cancellation inside the borrow
/// wins. Failed restores release all staging before the same host retries.
#[test]
fn restored_verifier_scratch() {
    let source = "function* g(){ {let x=41; yield /x/g.test('x'); return ++x;} }
                  var it=g(); it.next().value";
    for (_, policy) in presets() {
        let options = CompileOptions::default();
        let setup = run(compile(&Local, source, options, &policy)).unwrap();
        let next = run(compile(&Local, "it.next().value", options, &policy)).unwrap();
        let owner = Probe::default();
        let live = Realm::new(&owner, &policy);
        assert_eq!(run(live.execute(&setup)).unwrap(), Value::Boolean(true));
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let mut out = Output::new(encoding);
            let saved = live.snapshot(&mut out).unwrap();
            let clean = Probe::default();
            drop(run(Realm::restore(&clean, &policy, &saved, &mut out.input())).unwrap());
            let trace = clean.trace.into_inner().unwrap();
            let mut depths = 0;
            let mut patterns = 0;
            for (target, &(name, _)) in trace.iter().enumerate() {
                match name {
                    "verification_slots" => depths += 1,
                    "regexp_pattern" => patterns += 1,
                    _ => continue,
                }
                for mode in [Mode::ShrinkThenCancel, Mode::ShrinkAndCancel] {
                    let mut host = Probe::new(target, mode);
                    let error = run(Realm::restore(&host, &policy, &saved, &mut out.input()))
                        .err()
                        .expect("published after verifier scratch changed");
                    assert!(
                        matches!(
                            (mode, &error),
                            (
                                Mode::ShrinkThenCancel,
                                SnapshotError::Fault(Fault::Capacity)
                            ) | (
                                Mode::ShrinkAndCancel,
                                SnapshotError::Fault(Fault::Cancelled)
                            )
                        ),
                        "{name} at {target}: {error:?}"
                    );
                    assert_eq!(host.live.load(Relaxed), 0);
                    assert!(host.cancelled.swap(false, Relaxed));
                    host.mode = Mode::Exact;
                    host.trace.get_mut().unwrap().clear();
                    let copy =
                        run(Realm::restore(&host, &policy, &saved, &mut out.input())).unwrap();
                    assert_eq!(*host.trace.lock().unwrap(), trace);
                    assert_eq!(run(copy.execute(&next)).unwrap(), Value::Number(42.0));
                    drop(copy);
                    assert_eq!(host.live.load(Relaxed), 0);
                }
            }
            assert!(depths >= 2 && patterns >= 1);
        }
    }
}

/// Even an idle timer poll must latch cancellation during its final heap
/// read and leave pending promise jobs unable to run.
#[test]
fn cancelled_timer_scan() {
    for (_, policy) in presets() {
        let host = Probe::default();
        let realm = Realm::new(&host, &policy);
        let code = run(compile(
            &Local,
            "Promise.resolve().then(() => 1)",
            CompileOptions::default(),
            &policy,
        ))
        .unwrap();
        run(realm.execute(&code)).unwrap();
        let remaining = &host.heap_read.remaining;
        remaining.store(usize::MAX, Relaxed);
        assert_eq!(
            run(realm.poll_timeout()).unwrap(),
            jillclimb_interpreter::Timeout::Idle
        );
        let reads = usize::MAX - remaining.load(Relaxed);
        assert_ne!(reads, 0);
        host.heap_read.cancel.store(true, Relaxed);
        remaining.store(reads, Relaxed);
        assert!(matches!(
            run(realm.poll_timeout()),
            Err(ExecutionError::Fault(Fault::Cancelled))
        ));
        host.cancelled.store(false, Relaxed);
        assert!(matches!(
            run(realm.run_next_job()),
            Err(ExecutionError::Fault(Fault::Cancelled))
        ));
    }
}

/// Interrupt each storage site while registering a deadline, expiring it
/// through the embedder, and invoking the resulting guest reaction.
/// Fill the UTF-16 store so expiration must grow it before waking the waiter.
#[test]
fn finite_wait_storage() {
    let setup = "
        const a=new Int32Array(new SharedArrayBuffer(4));
        let observed='waiting';
        try {
            const wait=Atomics.waitAsync(a,0,0,1);
            wait.value.then(v=>{ observed=v; });
        } catch (_) { observed='caught'; }
        'w'.repeat(40000);";
    for (preset, policy) in presets() {
        let options = CompileOptions::default();
        let code = run(compile(&Local, setup, options, &policy)).unwrap();
        let check = run(compile(&Local, "observed==='timed-out'", options, &policy)).unwrap();
        let owner = Probe::default();
        let template = run(Pristine::new(&owner, &policy)).unwrap();
        exercise(
            preset,
            "finite-wait",
            &["buffer_bytes", "job_buffer", "frames"],
            |host| {
                let realm = Realm::from_template(host, &policy, &template);
                host.clock.set(0);
                let trial = async {
                    pin!(realm.execute(&code)).await?;
                    host.clock.set(1);
                    let start = host.trace.lock().unwrap().len();
                    assert!(matches!(
                        pin!(realm.poll_timeout()).await?,
                        jillclimb_interpreter::Timeout::Fired
                    ));
                    assert!(
                        host.trace.lock().unwrap()[start..]
                            .iter()
                            .any(|(name, _)| *name == "string_units")
                    );
                    assert!(pin!(realm.run_next_job()).await?);
                    pin!(realm.execute(&check)).await
                };
                let busy = || {
                    assert!(matches!(
                        run(realm.poll_timeout()),
                        Err(ExecutionError::Busy)
                    ))
                };
                host.drive(trial, busy).map(|result| match result {
                    Ok(value) => {
                        assert_eq!(value, Value::Boolean(true));
                        Ok(())
                    }
                    Err(ExecutionError::Fault(error)) => Err(error),
                    Err(error) => panic!("{error:?}"),
                })
            },
        );
    }
}

/// Guest handlers cannot hide failures while disposing, parking, resuming
/// or suppressing an earlier error. Failed reservations remain retryable.
#[test]
fn async_disposal_storage() {
    let source = "
        let s = new AsyncDisposableStack(), done;
        s.defer(() => { throw 1n; });
        s.adopt(3, v => { done = new ArrayBuffer(v); });
        s.use({[Symbol.dispose]() { throw 2n; }});
        s.use(null);
        s.defer(() => { throw 3n; });
        try {
            s.move().disposeAsync('arg').catch(e => {
                done = e.error === 1n && e.suppressed.error === 2n &&
                    e.suppressed.suppressed === 3n && done.byteLength === 3
            });
        } catch (e) { done = false }";
    for (preset, policy) in presets() {
        let code = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let check = run(compile(&Local, "done", CompileOptions::default(), &policy)).unwrap();
        let owner = Probe::default();
        let template = run(Pristine::new(&owner, &policy)).unwrap();
        let run_jobs = async |realm: &Realm<'_, Probe>| {
            for _ in 0..3 {
                assert!(pin!(realm.run_next_job()).await?);
            }
            assert!(!pin!(realm.run_next_job()).await?);
            pin!(realm.execute(&check)).await
        };
        let purposes = &["job_buffer", "suspensions", "buffer_bytes", "bigint_buffer"];
        exercise(preset, "dispose", purposes, |host| {
            let realm = Realm::from_template(host, &policy, &template);
            let future = async {
                pin!(realm.execute(&code)).await?;
                pin!(run_jobs(&realm)).await
            };
            let busy = || {
                assert!(matches!(
                    run(realm.run_next_job()),
                    Err(ExecutionError::Busy)
                ));
            };
            host.drive(future, busy).map(|r| match r {
                Ok(Value::Boolean(true)) => Ok(()),
                Err(ExecutionError::Fault(error)) => Err(error),
                other => panic!("{other:?}"),
            })
        });
    }
}
