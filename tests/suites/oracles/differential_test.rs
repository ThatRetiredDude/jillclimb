//! Native engines have host access. All source comes from bounded templates in this test.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::env;
use std::fmt::Write;
use std::fs;
use std::future::{Future, poll_fn};
use std::path::PathBuf;
use std::pin::pin;
use std::process::Command;
use std::sync::Mutex;
use std::task::{Context, Poll, Waker};

use jillclimb::{
    Capability, CompileError, CompileOptions, ExecutionError, ExtensionHost, ExtensionId, Fault,
    Host, HostBinding, HostDispatch, HostResult, Limit, ObjectHandle, Policy, Realm, Resource,
    Runtime, StringHandle, Value, ValueHandle, compile, export_cache, import_cache,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

const ENGINES: [&str; 3] = ["NODE", "BUN", "QJS"];
const PROBE: ExtensionId = ExtensionId::new(1);

const DRIVER: &str = include_str!("differential_cases/driver.js");

#[derive(Default)]
struct Recorder {
    trace: Mutex<Trace>,
}

impl Recorder {
    fn install_probe(realm: &Realm<'_, Self>) -> ObjectHandle {
        let binding = HostBinding::Function {
            arity: 2,
            service: PROBE,
        };
        run(realm.install(None, "probe", binding)).unwrap()
    }

    /// Each host call suspends once. All other services complete immediately.
    fn drive<F>(&self, future: F) -> F::Output
    where
        F: Future,
    {
        let before = self.trace.lock().unwrap().calls;
        let mut future = pin!(future);
        let mut context = Context::from_waker(Waker::noop());
        for pending in 0..32 {
            if let Poll::Ready(result) = future.as_mut().poll(&mut context) {
                assert_eq!(self.trace.lock().unwrap().calls - before, pending);
                return result;
            }
        }
        panic!("exceeded the bounded host schedule")
    }

    /// Preserve the boundaries between jobs, including jobs without calls.
    fn drain(&self, realm: &Realm<'_, Self>) -> Result<Vec<u32>, String> {
        let mut calls = Vec::new();
        for _ in 0..16 {
            match self.drive(realm.run_next_job()) {
                Ok(true) => calls.push(self.trace.lock().unwrap().calls),
                Ok(false) => return Ok(calls),
                Err(error) => return Err(format!("job:{error:?}")),
            }
        }
        Err("unexpected job count".to_owned())
    }
}

impl Host for Recorder {
    type Error = <Local as Host>::Error;

    fn cancelled(&self) -> bool {
        false
    }
}

jillclimb_host::implement_storage!(Recorder);

impl ExtensionHost for Recorder {
    async fn extension(
        request: HostDispatch<'_, Self>,
    ) -> Result<Option<HostResult<'_, Self>>, Self::Error> {
        let (host, service, call) = request.into_parts();
        assert_eq!(service, PROBE);
        let arg = call.values().next().unwrap_or(ValueHandle::Undefined);
        let text = primitive(arg, |_| {
            utf16(call.string(jillclimb::HostInput::Argument(0)).unwrap())
        });
        let count = {
            let mut trace = host.trace.lock().unwrap();
            trace.events.push(format!("call:{text}"));
            trace.calls += 1;
            trace.calls
        };
        let result = if call.arguments().get(1) == Some(&Value::Boolean(true)) {
            call.throw_argument(0).unwrap()
        } else {
            HostResult::Return(jillclimb::Immediate::Number(f64::from(count)))
        };
        let mut ready = false;
        poll_fn(|cx| {
            if ready {
                Poll::Ready(())
            } else {
                ready = true;
                cx.waker().wake_by_ref();
                Poll::Pending
            }
        })
        .await;
        Ok(Some(result))
    }
}

#[derive(Default)]
struct Trace {
    calls: u32,
    events: Vec<String>,
}

struct Sequence(u32);

impl Sequence {
    fn draw(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        self.0 >> 16
    }

    fn number(&mut self) -> u32 {
        match self.draw() % 8 {
            0 => 0,
            1 => 1,
            2 => 2_147_483_648,
            3 => u32::MAX,
            _ => self.draw(),
        }
    }

    fn choose(&mut self, values: &[&'static str]) -> &'static str {
        values[usize::try_from(self.draw()).unwrap() % values.len()]
    }

    fn expression(&mut self, operators: &[&'static str]) -> String {
        let mut value = self.number().to_string();
        for _ in 0..6 {
            let rhs = self.choose(&[
                "true",
                "false",
                "null",
                "(void 0)",
                "0",
                "(-0)",
                "5e-324",
                "1.7976931348623157e308",
                "9007199254740993",
                "0.1",
                "1e309",
            ]);
            let binary = self.choose(operators);
            let unary = self.choose(&["!", "+", "-", "~", "void"]);
            value = match self.draw() % 4 {
                0 => format!(
                    include_str!("differential_cases/unary.js.in"),
                    unary = unary,
                    value = value
                ),
                1 => format!(
                    include_str!("differential_cases/group_right.js.in"),
                    rhs = rhs,
                    binary = binary,
                    value = value
                ),
                2 => format!(
                    include_str!("differential_cases/group_left.js.in"),
                    value = value,
                    binary = binary,
                    rhs = rhs
                ),
                _ => format!(
                    include_str!("differential_cases/binary.js.in"),
                    value = value,
                    binary = binary,
                    rhs = rhs
                ),
            };
        }
        value
    }
}

fn programs(seed: u32) -> Vec<String> {
    let mut inputs = Vec::new();
    let mut seq = Sequence(seed);
    for _ in 0..32 {
        let a = seq.number();
        let b = seq.number();
        let c = seq.number();
        let arithmetic = seq.expression(&["+", "-", "*", "/", "%"]);
        inputs.extend([
            format!(
                include_str!("differential_cases/multiply_add.js.in"),
                a = a,
                b = b,
                c = c
            ),
            format!(
                include_str!("differential_cases/subtract_chain.js.in"),
                a = a,
                b = b,
                c = c
            ),
            format!(
                include_str!("differential_cases/remainder.js.in"),
                a = a,
                b = b,
                c = c
            ),
            format!(
                include_str!("differential_cases/divide_chain.js.in"),
                a = a,
                b = b,
                c = c
            ),
            format!(
                include_str!("differential_cases/divide_group.js.in"),
                a = a,
                b = b,
                c = c
            ),
            format!(
                include_str!("differential_cases/logical_not.js.in"),
                a = a,
                b = b
            ),
            format!(
                include_str!("differential_cases/bitwise_not.js.in"),
                a = a,
                b = b
            ),
            format!(include_str!("differential_cases/void.js.in"), a = a, b = b),
            format!(
                include_str!("differential_cases/invalid_power.js.in"),
                a = a,
                b = b
            ),
            format!(
                include_str!("differential_cases/blocks.js.in"),
                a = a,
                arithmetic = arithmetic
            ),
            format!(
                include_str!("differential_cases/radix.js.in"),
                a = a,
                b = b,
                c = c
            ),
            format!(
                include_str!("differential_cases/decimal_separator.js.in"),
                a = a
            ),
            format!(include_str!("differential_cases/octal.js.in"), a = a),
        ]);
    }
    // Append domains so prior seeds and case indices remain replayable.
    for _ in 0..32 {
        let a = seq.number();
        let b = seq.number();
        let c = seq.number();
        let unit = seq.draw();
        let scalar = 0x1_0000 + ((a ^ b) & 0xf_ffff);
        let lead = 0xd800 + ((scalar - 0x1_0000) >> 10);
        let trail = 0xdc00 + (scalar & 0x3ff);
        inputs.extend([
            seq.expression(&[
                "+", "-", "*", "/", "%", "<", ">", "<=", ">=", "==", "!=", "===", "!==", "&", "|",
                "^", "<<", ">>", ">>>", "&&", "||",
            ]),
            format!(
                include_str!("differential_cases/unsigned_shift.js.in"),
                a = a,
                b = b,
                c = c
            ),
            format!(
                include_str!("differential_cases/signed_shift.js.in"),
                a = a,
                c = c,
                b = b
            ),
            format!(
                include_str!("differential_cases/logical_chain.js.in"),
                a = a,
                b = b,
                c = c
            ),
            format!(
                include_str!("differential_cases/logical_surrogate.js.in"),
                a = a,
                b = b,
                unit = unit
            ),
            format!(
                include_str!("differential_cases/scalar_escape.js.in"),
                scalar = scalar,
                lead = lead,
                trail = trail
            ),
        ]);
    }
    for _ in 0..16 {
        let a = seq.number();
        let b = seq.number();
        let c = seq.number();
        let unit = seq.draw();
        inputs.extend([
            format!(
                include_str!("differential_cases/missing_operand.js.in"),
                a = a
            ),
            format!(include_str!("differential_cases/strict_octal.js.in"), a = a),
            format!(
                include_str!("differential_cases/coalesce.js.in"),
                a = a,
                b = b,
                c = c
            ),
            format!(
                include_str!("differential_cases/conditional_throw.js.in"),
                a = a,
                b = b,
                c = c
            ),
            format!(
                include_str!("differential_cases/throw_surrogate.js.in"),
                unit = unit
            ),
            format!(
                include_str!("differential_cases/catch.js.in"),
                a = a,
                b = b,
                c = c
            ),
            format!(
                include_str!("differential_cases/finally_throw.js.in"),
                a = a,
                c = c,
                b = b
            ),
            format!(
                include_str!("differential_cases/continue_loop.js.in"),
                a = a,
                b = b,
                c = c
            ),
            format!(
                include_str!("differential_cases/switch.js.in"),
                a = a,
                b = b,
                c = c
            ),
            format!(
                include_str!("differential_cases/labeled_break.js.in"),
                a = a,
                c = c,
                b = b
            ),
        ]);
    }
    // Each decimal digit of t records one observable effect in evaluation order.
    for _ in 0..8 {
        let a = seq.number();
        let b = seq.number();
        let stop = seq.draw() % 4;
        inputs.extend([
            format!(
                include_str!("differential_cases/short_circuit_order.js.in"),
                a = a,
                b = b
            ),
            format!(include_str!("differential_cases/catch_order.js.in"), b = b),
            format!(
                include_str!("differential_cases/continue_order.js.in"),
                stop = stop
            ),
            format!(
                include_str!("differential_cases/switch_order.js.in"),
                stop = stop
            ),
            format!(
                include_str!("differential_cases/shadow.js.in"),
                a = a,
                b = b
            ),
            format!(
                include_str!("differential_cases/reassign_const.js.in"),
                a = a,
                b = b
            ),
            format!(
                include_str!("differential_cases/self_initializer.js.in"),
                a = a,
                b = b
            ),
            format!(
                include_str!("differential_cases/increment.js.in"),
                stop = stop
            ),
            format!(
                include_str!("differential_cases/logical_assign.js.in"),
                stop = stop,
                a = a
            ),
            format!(
                include_str!("differential_cases/typeof_missing.js.in"),
                a = a
            ),
        ]);
    }
    for _ in 0..4 {
        let a = seq.number();
        let b = seq.number();
        let index = seq.draw() % 4;
        let unit = seq.draw();
        inputs.extend([
            format!(include_str!("differential_cases/alias.js.in"), a = a, b = b),
            format!(
                include_str!("differential_cases/inherit.js.in"),
                a = a,
                b = b
            ),
            format!(
                include_str!("differential_cases/key_spelling.js.in"),
                a = a,
                b = b
            ),
            format!(
                include_str!("differential_cases/numeric_key.js.in"),
                a = a,
                b = b
            ),
            format!(
                include_str!("differential_cases/key_order.js.in"),
                a = a,
                b = b
            ),
            format!(
                include_str!("differential_cases/sparse_array.js.in"),
                a = a,
                b = b,
                index = index
            ),
            format!(
                include_str!("differential_cases/sparse_length.js.in"),
                a = a
            ),
            format!(
                include_str!("differential_cases/shrink_length.js.in"),
                a = a,
                b = b
            ),
            format!(
                include_str!("differential_cases/grow_length.js.in"),
                index = index,
                a = a
            ),
            format!(
                include_str!("differential_cases/index_order.js.in"),
                a = a,
                b = b
            ),
            format!(
                include_str!("differential_cases/assign_order.js.in"),
                a = a,
                b = b
            ),
            format!(
                include_str!("differential_cases/optional_index.js.in"),
                a = a
            ),
            format!(
                include_str!("differential_cases/optional_call.js.in"),
                a = a
            ),
            format!(include_str!("differential_cases/null_assign.js.in"), a = a),
            format!(
                include_str!("differential_cases/null_index.js.in"),
                index = index
            ),
            format!(include_str!("differential_cases/number_call.js.in"), a = a),
            format!(
                include_str!("differential_cases/json_array.js.in"),
                a = a,
                b = b,
                index = index
            ),
            format!(include_str!("differential_cases/json_invalid.js.in"), a = a),
            format!(
                include_str!("differential_cases/json_duplicate.js.in"),
                a = a,
                b = b
            ),
            format!(
                include_str!("differential_cases/surrogate_index.js.in"),
                unit = unit,
                index = index
            ),
            format!(
                include_str!("differential_cases/surrogate_length.js.in"),
                unit = unit
            ),
            format!(include_str!("differential_cases/normalize.js.in"), a = a),
            format!(
                include_str!("differential_cases/normalize_invalid.js.in"),
                a = a
            ),
            format!(
                include_str!("differential_cases/negative_length.js.in"),
                a = a
            ),
        ]);
    }
    for _ in 0..4 {
        let a = seq.number();
        let b = seq.number();
        let index = seq.draw() % 3;
        inputs.extend([
            format!(include_str!("differential_cases/counter.js.in"), a = a),
            format!(
                include_str!("differential_cases/recursion.js.in"),
                a = a,
                index = index
            ),
            format!(
                include_str!("differential_cases/constructor.js.in"),
                a = a,
                b = b
            ),
            format!(
                include_str!("differential_cases/closure.js.in"),
                a = a,
                b = b
            ),
            format!(
                include_str!("differential_cases/loop_binding.js.in"),
                index = index
            ),
            format!(
                include_str!("differential_cases/finally_catch.js.in"),
                a = a
            ),
            format!(
                include_str!("differential_cases/finally_return.js.in"),
                a = a,
                index = index,
                b = b
            ),
            format!(
                include_str!("differential_cases/receiver.js.in"),
                b = b,
                a = a
            ),
        ]);
    }
    inputs
}

fn host_programs(seed: u32) -> Vec<String> {
    let mut seq = Sequence(seed);
    let mut inputs = Vec::new();
    for _ in 0..4 {
        let a = seq.number();
        let b = seq.number();
        let c = seq.number();
        let unit = seq.draw();
        inputs.extend([
            format!(
                include_str!("differential_cases/probe_order.js.in"),
                a = a,
                b = b,
                c = c
            ),
            format!(
                include_str!("differential_cases/probe_logical.js.in"),
                a = a,
                b = b,
                c = c
            ),
            format!(
                include_str!("differential_cases/probe_closure.js.in"),
                a = a
            ),
            format!(
                include_str!("differential_cases/probe_throw.js.in"),
                a = a,
                b = b
            ),
            format!(
                include_str!("differential_cases/probe_surrogate.js.in"),
                a = a,
                unit = unit
            ),
            format!(
                include_str!("differential_cases/promise_chain.js.in"),
                a = a,
                b = b,
                c = c
            ),
            format!(
                include_str!("differential_cases/promise_executor.js.in"),
                a = a,
                b = b,
                c = c
            ),
            format!(
                include_str!("differential_cases/promise_reject.js.in"),
                a = a,
                b = b
            ),
            format!(
                include_str!("differential_cases/promise_throw.js.in"),
                a = a,
                c = c
            ),
            format!(
                include_str!("differential_cases/thenable.js.in"),
                a = a,
                b = b,
                c = c
            ),
            format!(
                include_str!("differential_cases/pending_throw.js.in"),
                b = b,
                a = a
            ),
        ]);
    }
    inputs
}

/// Each prefix of the job schedule leaves a different set of parked frames.
fn generator_programs(seed: u32) -> Vec<String> {
    let mut seq = Sequence(seed);
    let mut inputs = Vec::new();
    for first in ["next", "return", "throw"] {
        let a = seq.number();
        let b = seq.number();
        let c = seq.number();
        let second = seq.choose(&["next", "return", "throw"]);
        inputs.push(format!(
            include_str!("differential_cases/generator_programs.js.in"),
            a = a,
            first = first,
            b = b,
            second = second,
            c = c
        ));
        inputs.push(format!(
            include_str!("differential_cases/generator_programs_2.js.in"),
            a = a,
            c = c,
            b = b
        ));
        inputs.push(format!(
            include_str!("differential_cases/generator_programs_3.js.in"),
            a = a
        ));
        inputs.push(format!(
            include_str!("differential_cases/generator_programs_4.js.in"),
            a = a,
            b = b,
            c = c
        ));
    }
    inputs
}

/// Queue requests while the head awaits a value, a return or a delegate.
/// Terminal reactions record both result fields or the rejection.
fn async_generator_programs(seed: u32) -> Vec<String> {
    let mut seq = Sequence(seed);
    let mut inputs = Vec::new();
    let results = include_str!("differential_cases/async_generator_programs.raw.js");
    for op in ["next", "return", "throw"] {
        let a = seq.number();
        let b = seq.number();
        let c = seq.number();
        inputs.push(format!(
            include_str!("differential_cases/async_generator_programs.js.in"),
            results = results,
            a = a,
            op = op,
            b = b,
            c = c
        ));
    }
    for settle in ["resolve", "reject"] {
        let a = seq.number();
        let b = seq.number();
        inputs.push(format!(
            include_str!("differential_cases/async_generator_programs_2.js.in"),
            results = results,
            settle = settle,
            b = b,
            a = a
        ));
        inputs.push(format!(
            include_str!("differential_cases/async_generator_programs_3.js.in"),
            results = results,
            settle = settle,
            a = a,
            b = b
        ));
    }
    let a = seq.number();
    let b = seq.number();
    inputs.push(format!(
        include_str!("differential_cases/async_generator_programs_4.js.in"),
        results = results,
        a = a,
        b = b
    ));
    inputs
}

fn await_programs(seed: u32) -> Vec<String> {
    let mut seq = Sequence(seed);
    let mut inputs = Vec::new();
    for settle in ["resolve", "reject"] {
        let a = seq.number();
        let b = seq.number();
        let c = seq.number();
        inputs.push(format!(
            include_str!("differential_cases/await_programs.js.in"),
            settle = settle,
            a = a,
            b = b,
            c = c
        ));
        inputs.push(format!(
            include_str!("differential_cases/await_programs_2.js.in"),
            a = a,
            settle = settle,
            b = b,
            c = c
        ));
        inputs.push(format!(
            include_str!("differential_cases/await_programs_3.js.in"),
            settle = settle,
            a = a,
            b = b,
            c = c
        ));
        inputs.push(format!(
            include_str!("differential_cases/await_programs_4.js.in"),
            a = a,
            settle = settle,
            b = b,
            c = c
        ));
    }
    inputs
}

fn observe(source: &str, strict: bool, grant_probe: bool) -> String {
    let policy = Policy::default();
    let options = CompileOptions {
        strict,
        ..CompileOptions::default()
    };
    let program = match run(compile(&Local, source, options, &policy)) {
        Ok(program) => program,
        Err(CompileError::Syntax { .. }) => return "error:SyntaxError".to_owned(),
        Err(error) => return format!("compile:{error:?}"),
    };
    if !grant_probe {
        let realm = Realm::new(&Local, &policy);
        return completion(&realm, run(realm.execute_value(&program)));
    }
    let host = Recorder::default();
    let realm = Realm::new(&host, &policy);
    Recorder::install_probe(&realm);
    let outcome = completion(&realm, host.drive(realm.execute_value(&program)));
    host.trace.lock().unwrap().events.push(outcome);
    if let Err(error) = host.drain(&realm) {
        return error;
    }
    host.trace.lock().unwrap().events.join(" ")
}

fn resume_jobs(
    host: &Recorder,
    realm: &Realm<'_, Recorder>,
    probe: &jillclimb::OwnedObject<'_>,
    source: &str,
) -> Vec<u32> {
    let calls = host.trace.lock().unwrap().calls;
    // Even a permissive destination must honor saved limits.
    let ceiling = Policy::permissive();
    let recorded = host.trace.lock().unwrap().events.len();
    let images = [Encoding::Fixed, Encoding::Varint].map(|format| {
        let mut output = Output::new(format);
        let checkpoint = realm.snapshot(&mut output).unwrap();
        (checkpoint, output)
    });

    // Only the restored instance needs a fresh service grant.
    let jobs = host.drain(realm).unwrap();
    let mut expected = Output::new(Encoding::Fixed);
    let complete = realm.snapshot(&mut expected).unwrap();
    for (checkpoint, output) in images {
        let denied = Recorder::default();
        let unbound = run(Realm::restore(
            &denied,
            &ceiling,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        let local = unbound
            .restored_object(checkpoint.object(probe.key()).unwrap())
            .unwrap();
        let result = denied.drive(unbound.call(
            unbound.object_handle(&local).unwrap(),
            ValueHandle::Undefined,
            &[],
        ));
        assert!(
            matches!(
                result,
                Err(ExecutionError::Fault(Fault::MissingCapability(
                    Capability::Extension
                )))
            ),
            "{source} {result:?}"
        );
        assert_eq!(denied.trace.lock().unwrap().calls, 0);
        drop(local);
        drop(unbound);

        // Service identity and response position stay with the host.
        let resumed = Recorder::default();
        resumed.trace.lock().unwrap().calls = calls;
        let restored = run(Realm::restore(
            &resumed,
            &ceiling,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        let probe = restored
            .restored_object(checkpoint.object(probe.key()).unwrap())
            .unwrap();
        restored
            .bind_function(restored.object_handle(&probe).unwrap(), Some(PROBE))
            .unwrap();
        assert_eq!(resumed.drain(&restored).unwrap(), jobs, "{source}");
        assert_eq!(
            resumed.trace.lock().unwrap().events.as_slice(),
            &host.trace.lock().unwrap().events[recorded..],
            "{source}"
        );
        let mut recovered = Output::new(Encoding::Fixed);
        let after = restored.snapshot(&mut recovered).unwrap();
        assert!(recovered.bytes() == expected.bytes(), "{source}");
        assert_eq!(after.budget().policy(), complete.budget().policy());
        for &resource in Resource::ALL {
            assert_eq!(
                after.budget().used(resource),
                complete.budget().used(resource),
                "{source} {resource:?}"
            );
        }
    }
    jobs
}

fn completion<H>(
    realm: &Realm<'_, H>,
    outcome: Result<ValueHandle, ExecutionError<H::Error>>,
) -> String
where
    H: Runtime,
{
    let (kind, value) = match outcome {
        Ok(value) => ("normal", value),
        Err(ExecutionError::Exception(value)) => {
            if let Some(kind) = realm.error_kind(value).unwrap() {
                return format!("throw:{kind}");
            }
            ("throw", value)
        }
        Err(error) => return format!("execute:{error:?}"),
    };
    let result = primitive(value, |id| realm.with_string(id, utf16).unwrap());
    format!("{kind}:{result}")
}

fn primitive(value: ValueHandle, read_string: impl FnOnce(StringHandle) -> String) -> String {
    match value {
        ValueHandle::Undefined => "undefined".to_owned(),
        ValueHandle::Null => "null".to_owned(),
        ValueHandle::Boolean(value) => value.to_string(),
        ValueHandle::Number(value) if value.is_nan() => "NaN".to_owned(),
        ValueHandle::Number(value) => format!("f64:{:016x}", value.to_bits()),
        ValueHandle::String(id) => read_string(id),
        unexpected => format!("unexpected:{unexpected:?}"),
    }
}

fn utf16(units: &[u16]) -> String {
    let mut result = String::from("utf16:");
    for unit in units {
        write!(result, "{unit:04x}").unwrap();
    }
    result
}

fn oracle(engine: &str, sources: &[String], strict: bool) -> Vec<String> {
    let mut driver = format!(
        include_str!("differential_cases/oracle_setup.js.in"),
        strict = strict,
        DRIVER = DRIVER
    );
    for (index, source) in sources.iter().enumerate() {
        // Printable ASCII's Rust Debug escapes for strings are also valid JavaScript.
        assert!(source.bytes().all(|b| (b' '..=b'~').contains(&b)));
        writeln!(
            driver,
            include_str!("differential_cases/oracle_run.js.in"),
            index = index,
            source = source
        )
        .unwrap();
    }
    let output = Command::new(env::var_os(engine).unwrap())
        .env_clear()
        .args(["-e", &driver])
        .output()
        .unwrap();
    assert!(output.status.success(), "{engine} {output:?}");
    let mut results = vec![String::new(); sources.len()];
    let mut completions = 0;
    for line in std::str::from_utf8(&output.stdout).unwrap().lines() {
        let (index, result) = line.split_once(' ').unwrap();
        let index = index.parse::<usize>().unwrap();
        if !result.starts_with("call:") {
            assert_eq!(index, completions, "{engine}");
            completions += 1;
        }
        let trace = &mut results[index];
        if !trace.is_empty() {
            trace.push(' ');
        }
        trace.push_str(result);
    }
    assert_eq!(completions, sources.len(), "{engine}");
    results
}

fn seed() -> u32 {
    match env::var("JILLCLIMB_DIFFERENTIAL_SEED") {
        Ok(value) => value.parse().unwrap(),
        Err(env::VarError::NotPresent) => 0x57a9_0b6d,
        Err(error) => panic!("{error}"),
    }
}

/// Observations preserve signed zero, NaN, lone surrogates and abrupt completion.
#[test]
fn oracle_controls() {
    let sources = [
        include_str!("differential_cases/oracle_controls.raw.js"),
        include_str!("differential_cases/oracle_controls_2.raw.js"),
        include_str!("differential_cases/oracle_controls_3.raw.js"),
        include_str!("differential_cases/oracle_controls_4.raw.js"),
        include_str!("differential_cases/oracle_controls_5.raw.js"),
        include_str!("differential_cases/oracle_controls_6.raw.js"),
        include_str!("differential_cases/oracle_controls_7.raw.js"),
        include_str!("differential_cases/oracle_controls_8.raw.js"),
    ]
    .map(String::from);
    for engine in ENGINES {
        assert_eq!(
            oracle(engine, &sources, false),
            [
                "normal:f64:8000000000000000",
                "normal:NaN",
                "normal:utf16:d800",
                "throw:f64:0000000000000000",
                "error:SyntaxError",
                "throw:SyntaxError",
                "call:null call:false throw:f64:4000000000000000",
                "call:undefined normal:f64:3ff0000000000000 call:true call:null call:false",
            ],
            "{engine}"
        );
    }
}

/// `GetValue` saves the key on a reference for `PutValue`. On a simple write
/// `PutValue` checks the base after the RHS and before key coercion (§6.2.5).
#[test]
fn computed_reference_effects() {
    // Pinned Node converts the key a second time when writing these results.
    // A changing key then writes a different property. Check the specification.
    for strict in [false, true] {
        for write in [
            include_str!("differential_cases/computed_reference_effects.js"),
            include_str!("differential_cases/computed_reference_effects_2.js"),
            include_str!("differential_cases/computed_reference_effects_3.js"),
            include_str!("differential_cases/computed_reference_effects_4.js"),
        ] {
            let source = format!(
                include_str!("differential_cases/computed_reference_effects.js.in"),
                write = write
            );
            assert_eq!(observe(&source, strict, false), "normal:true", "{source}");
        }
        // Pinned Bun and QuickJS-NG coerce the key even with a null base.
        let source = include_str!("differential_cases/computed_reference_effects_5.js");
        assert_eq!(observe(source, strict, false), "normal:true", "{source}");
    }
}

/// Reproducible probes expose primitive values, control flow and abrupt completions.
/// Replay a held-out run using `--test_env=JILLCLIMB_DIFFERENTIAL_SEED=<decimal u32>`.
#[test]
fn seeded_expressions() {
    let seed = seed();
    let mut sources = programs(seed);
    let first_with_probe = sources.len();
    sources.extend(host_programs(seed));
    let mut report = String::from("seed\tstrict\tindex\tsource\tjillclimb\tNODE\tBUN\tQJS\n");
    let mut mismatches = 0;
    for strict in [false, true] {
        let [node, bun, qjs] = ENGINES.map(|engine| {
            let mut traces = Vec::new();
            // Each native invocation receives a single size-limited command argument.
            for batch in sources.chunks(256) {
                traces.extend(oracle(engine, batch, strict));
            }
            traces
        });
        for (index, source) in sources.iter().enumerate() {
            let (n, b, q) = (&node[index], &bun[index], &qjs[index]);
            let observed = observe(source, strict, index >= first_with_probe);
            writeln!(
                report,
                "{seed}\t{strict}\t{index}\t{source}\t{observed}\t{n}\t{b}\t{q}"
            )
            .unwrap();
            if observed != *n || n != b || n != q {
                mismatches += 1;
                eprintln!(
                    "{seed}/{index} strict={strict} {source:?}: jillclimb={observed} node={n} bun={b} qjs={q}"
                );
            }
        }
    }
    if let Some(directory) = env::var_os("TEST_UNDECLARED_OUTPUTS_DIR") {
        fs::write(PathBuf::from(directory).join("expressions.tsv"), report).unwrap();
    }
    assert_eq!(mismatches, 0, "seed={seed}, {} modes", 2 * sources.len());
}

/// Imported programs must honor the receiving host's limits. Checkpoint them
/// between jobs and compare both restored traces with fresh compilation.
#[test]
fn seeded_restores() {
    let seed = seed();
    check_restores(seed, &host_programs(seed), 3, "restores.tsv");
}

/// Generator activations and pending completions must survive both snapshot
/// encodings. Compare continuation effects and fuel with uninterrupted jobs.
#[test]
fn seeded_generator_restores() {
    let seed = seed();
    check_restores(seed, &generator_programs(seed), 4, "parked.tsv");
}

/// A second await in finally preserves or replaces the pending return or throw.
/// Restoring between jobs retains the shared object and ignores late settlements.
#[test]
fn seeded_async_completions() {
    let seed = seed();
    let mut seq = Sequence(seed);
    let mut sources = Vec::new();
    for settle in ["resolve", "reject"] {
        for completion in [
            "",
            include_str!("differential_cases/seeded_async_completions.raw.js"),
            include_str!("differential_cases/seeded_async_completions_2.raw.js"),
        ] {
            let start = seq.number();
            sources.push(format!(
                include_str!("differential_cases/seeded_async_completions.js.in"),
                settle = settle,
                start = start,
                completion = completion
            ));
        }
    }
    check_suspensions(seed, &sources, "async-completions.tsv");
    check_restores(seed, &sources, 6, "async-jobs.tsv");
}

/// Await handlers and generator request queues survive a cache round trip,
/// suspended host effects, and both encodings at varied idle job boundaries.
#[test]
fn seeded_async_restores() {
    let seed = seed();
    check_restores(seed, &await_programs(seed), 7, "await-jobs.tsv");
    check_restores(
        seed,
        &async_generator_programs(seed),
        8,
        "generator-jobs.tsv",
    );
}

fn check_restores(seed: u32, sources: &[String], prefix_count: u32, filename: &str) {
    let trusted = Policy::permissive();
    let mut schedule = Sequence(seed);
    let mut report = String::from("seed\tstrict\tsource\tprefix_jobs\tcalls\tjob_calls\ttrace\n");
    for strict in [false, true] {
        let options = CompileOptions {
            strict,
            ..CompileOptions::default()
        };
        for source in sources {
            let input = source.clone();
            let compiled = run(compile(&Local, &input, options, &trusted)).unwrap();
            drop(input);
            let program = run(import_cache(
                &Local,
                source,
                options,
                &trusted,
                &mut export_cache(&compiled),
            ))
            .unwrap();
            drop(compiled);

            let mut policy = Policy::default();
            policy.set(
                Resource::VerifyWork,
                Limit::Finite(program.verify_work() - 1),
            );
            let restricted = Realm::new(&Local, &policy);
            assert!(matches!(
                run(restricted.execute(&program)),
                Err(ExecutionError::Fault(Fault::Exhausted(
                    Resource::VerifyWork
                )))
            ));
            drop(restricted);
            policy.set(Resource::VerifyWork, Limit::Finite(program.verify_work()));
            let host = Recorder::default();
            let realm = Realm::new(&host, &policy);
            let probe = realm
                .retain_object(Recorder::install_probe(&realm))
                .unwrap();
            let outcome = completion(&realm, host.drive(realm.execute_value(&program)));
            host.trace.lock().unwrap().events.push(outcome);
            drop(program);
            let mut prefix = 0;
            for _ in 0..schedule.draw() % prefix_count {
                if !host.drive(realm.run_next_job()).unwrap() {
                    break;
                }
                prefix += 1;
            }
            let calls = host.trace.lock().unwrap().calls;
            let jobs = resume_jobs(&host, &realm, &probe, source);
            let trace = host.trace.lock().unwrap().events.join(" ");
            assert_eq!(trace, observe(source, strict, true), "{source}");
            writeln!(
                report,
                "{seed}\t{strict}\t{source}\t{prefix}\t{calls}\t{jobs:?}\t{trace}"
            )
            .unwrap();
        }
    }
    if let Some(directory) = env::var_os("TEST_UNDECLARED_OUTPUTS_DIR") {
        fs::write(PathBuf::from(directory).join(filename), report).unwrap();
    }
}

/// Promise jobs interleave generator suspensions and awaits with host effects.
/// Compare the exact effect order and completion with all three native engines.
#[test]
fn seeded_suspensions() {
    let seed = seed();
    let mut sources = generator_programs(seed);
    sources.extend(await_programs(seed));
    check_suspensions(seed, &sources, "suspensions.tsv");
}

/// Pipelined async generator requests must complete in the specified order
/// even if a delegate, finalizer or explicit return yields a pending value.
#[test]
fn seeded_async_generators() {
    let seed = seed();
    check_suspensions(
        seed,
        &async_generator_programs(seed),
        "async_generators.tsv",
    );
}

fn check_suspensions(seed: u32, sources: &[String], filename: &str) {
    let mut report = String::from("seed\tstrict\tsource\tjillclimb\tNODE\tBUN\tQJS\n");
    let mut errors = 0;
    for strict in [false, true] {
        let [node, bun, qjs] = ENGINES.map(|name| oracle(name, sources, strict));
        for (i, source) in sources.iter().enumerate() {
            let (n, b, q) = (&node[i], &bun[i], &qjs[i]);
            let observed = observe(source, strict, true);
            writeln!(
                report,
                "{seed}\t{strict}\t{source}\t{observed}\t{n}\t{b}\t{q}"
            )
            .unwrap();
            assert!(n.contains(" normal:f64:") && n.matches("call:").count() > 1);
            if observed != *n || n != b || n != q {
                errors += 1;
                eprintln!(
                    "{seed}/{i} strict={strict} {source:?}: jillclimb={observed} node={n} bun={b} qjs={q}"
                );
            }
        }
    }
    if let Some(directory) = env::var_os("TEST_UNDECLARED_OUTPUTS_DIR") {
        fs::write(PathBuf::from(directory).join(filename), report).unwrap();
    }
    assert_eq!(errors, 0, "seed={seed}");
}

/// Retained raw tokens keep their brand and spelling. Nested callbacks can
/// suspend or throw as a boxed replacer key interns an earlier numeric key.
#[test]
fn seeded_json_jobs() {
    let seed = seed();
    let mut seq = Sequence(seed);
    let mut sources = Vec::new();
    let digits = seq.number();
    let unit = seq.draw();
    for token in [
        "-0.00".to_owned(),
        format!("1.{digits}e+400"),
        format!("9{digits}0000000000000001"),
        format!(r#""\ud800\u{unit:04x}""#),
    ] {
        let index = 100_000 + seq.draw();
        for fail in [false, true] {
            let json = format!("[{token}]");
            let source = format!(
                include_str!("differential_cases/seeded_json_jobs.js.in"),
                json = json,
                index = index,
                fail = fail
            );
            let text = |s: &str| utf16(&s.encode_utf16().collect::<Vec<_>>());
            let hint = text("string");
            let value = format!("f64:{:016x}", f64::from(index).to_bits());
            let first = if fail {
                value.clone()
            } else {
                text(&format!(r#"{{"{index}":{token},"raw":{token}}}"#))
            };
            let second = text(&format!("[{token},{{}}]"));
            let expected = format!(
                "call:true normal:f64:3ff0000000000000 call:true call:{hint} call:{value} call:{first} call:{second}"
            );
            assert_eq!(observe(&source, false, true), expected, "{seed} {source}");
            sources.push(source);
        }
    }
    check_suspensions(seed, &sources, "json.tsv");
    check_restores(seed, &sources, 2, "json-jobs.tsv");
}

/// String iterator aliases must share a cursor even across a snapshot. Resuming
/// a job must not repeat receiver conversion or split a valid surrogate pair.
#[test]
fn seeded_string_iterator_restores() {
    let seed = seed();
    let mut seq = Sequence(seed);
    let mut sources = Vec::new();
    for park in 0..=5 {
        let low = 0xdc00 + seq.draw() % 1024;
        let high = 0xd800 + seq.draw() % 1024;
        let source = format!(
            include_str!("differential_cases/seeded_string_iterator_restores.js.in"),
            low = low,
            high = high,
            park = park
        );
        let trace = observe(&source, false, true);
        // Twelve iterator fields, two receiver conversions, two type checks,
        // the thrown value, the park point and identity after the last job.
        assert_eq!(
            trace.matches("call:").count(),
            19,
            "{seed} {source} {trace}"
        );
        assert!(trace.ends_with(" call:true"), "{seed} {source} {trace}");
        sources.push(source);
    }
    check_suspensions(seed, &sources, "string_iterators.tsv");
    check_restores(seed, &sources, 1, "string_iterator_restores.tsv");
}

/// A parked for-in must retain visited and pending keys. Resume after
/// writes through a prototype alias, including early return and throw.
#[test]
fn seeded_for_in_restores() {
    let seed = seed();
    let mut seq = Sequence(seed);
    let mut sources = Vec::new();
    for close in ["next", "return", "throw"] {
        for park in 1..=7 {
            let key = seq.choose(&["2", "01", "4294967294", "4294967295", "\\uD800"]);
            let inherit = seq.draw();
            let own = seq.draw();
            let enumerable = seq.draw().is_multiple_of(2);
            sources.push(format!(
                include_str!("differential_cases/seeded_for_in_restores.js.in"),
                key = key,
                enumerable = enumerable,
                park = park,
                inherit = inherit,
                own = own,
                close = close
            ));
        }
    }
    check_suspensions(seed, &sources, "for_in.tsv");
    check_restores(seed, &sources, 1, "for_in_restores.tsv");
}

/// Two parked name assignments share a generator frame with two enumeration
/// cursors. Only a normal resume uses the pre-yield values for both writes.
#[test]
fn parked_assignments_in_for_in() {
    let mut sources = Vec::new();
    for resume in ["next", "return", "throw"] {
        let writes = resume == "next";
        let thrown = resume == "throw";
        sources.push(format!(
            include_str!("differential_cases/parked_assignments_in_for_in.js.in"),
            resume = resume,
            thrown = thrown,
            writes = writes
        ));
    }
    let seed = seed();
    check_suspensions(seed, &sources, "parked-assignments.tsv");
    for strict in [false, true] {
        for source in &sources {
            assert!(
                observe(source, strict, true).ends_with(" call:true"),
                "{source}"
            );
        }
    }
    check_restores(seed, &sources, 1, "parked-assignments-restored.tsv");
}
