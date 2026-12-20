//! Measure fixed workloads in fresh realms with deterministic time and entropy.
//!
//! Wall time and Callgrind counts cover JS compilation through verification.
//! For scripts the source size includes adapter code and embedded literals.
//! Execution includes realm setup, guest checks and teardown, and all ready jobs.
//! Fixture I/O, final host checks and realm destruction fall outside both phases.
//! Generated fixtures use their own workers and measurement boundaries.
//!
//! Wasm binaries are decompressed before measurement. Installing the API,
//! copying assets, validating and instantiating modules, and calling across
//! engines all count toward execution. Resource totals include the JavaScript
//! realm and the Wasm store.
#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::env;
use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;
use std::time::Instant;

use jillclimb::{
    CompileError, CompileOptions, ExecutionError, Fault, HostBinding, Limit, Policy, Realm,
    Resource, ValueHandle,
};
use jillclimb_benchmark_corpus::{Corpus, Script};
use jillclimb_benchmark_plan::{PLAN, dry_run};
use jillclimb_benchmark_source::{Code, Source};
use jillclimb_callgrind::Profiler;
use jillclimb_immediate_executor::run;
use jillclimb_tick_clock::TickClock;
use jillclimb_wasm_js_host::{ASSET, Error, Javascript, SERVICE, Wasm};

type Completion<'h, 'w> = (Realm<'h, Javascript<'w>>, ValueHandle);

pub struct Suite {
    name: String,
    count: usize,
    cases: BTreeSet<String>,
    output: File,
    limits: File,
    policy: Policy,
    profiler: Option<Profiler>,
    validated: usize,
}

impl Suite {
    /// Create the per-case reports.
    ///
    /// # Panics
    /// The Bazel environment or output directory is invalid.
    pub fn new(name: &str, count: usize) -> Self {
        let output_dir = PathBuf::from(std::env::var_os("TEST_UNDECLARED_OUTPUTS_DIR").unwrap());
        let mut output = File::create(output_dir.join("metrics.tsv")).unwrap();
        writeln!(
            output,
            "suite\tcase\tstatus\tsource_bytes\tcompile_ns\texecute_ns\tfuel\tlive_bytes\tdetail"
        )
        .unwrap();
        let mut limits = File::create(output_dir.join("limits.tsv")).unwrap();
        write!(limits, "case").unwrap();
        for resource in Resource::ALL {
            write!(limits, "\t{}", resource.name()).unwrap();
        }
        writeln!(limits).unwrap();
        Self {
            name: name.to_owned(),
            count,
            cases: BTreeSet::new(),
            output,
            limits,
            policy: Policy::permissive(),
            profiler: Profiler::from_env(&output_dir).expect("Callgrind setup failed"),
            validated: 0,
        }
    }

    /// Measure a generated fixture in a dedicated worker. An oracle can
    /// return times without claiming interpreter resource counters.
    ///
    /// # Panics
    /// A case is duplicated, a fixture is missing or output fails.
    pub fn run_fixture(
        &mut self,
        name: &str,
        size: usize,
        note: &str,
        measure: impl FnOnce(
            Option<&mut Profiler>,
            &mut Timing,
        ) -> Result<Option<(usize, usize)>, String>,
    ) {
        let mut timing = Timing::default();
        let result = measure(self.profiler.as_mut(), &mut timing);
        if matches!(result, Ok(Some(_))) {
            self.record_limits(name);
        }
        self.publish(name, size, note, timing, result);
    }

    pub fn run_script(&mut self, name: &str, script: &Script) {
        let Script {
            source,
            assets,
            note,
        } = script;
        self.record_limits(name);
        let suite = &self.name;
        let size = source.len();
        let mut timing = Timing::default();
        let result = match &mut self.profiler {
            Some(profiler) => profiler
                .run(suite, name, source, assets)
                .map_err(|e| format!("profile: {e}")),
            None => measure(source, assets, &self.policy, Some(&mut timing)),
        };
        self.publish(name, size, note, timing, result.map(Some));
    }

    fn publish(
        &mut self,
        name: &str,
        size: usize,
        note: &str,
        timing: Timing,
        result: Result<Option<(usize, usize)>, String>,
    ) {
        let suite = &self.name;
        assert!(self.cases.insert(name.to_owned()), "duplicate {name}");
        let elapsed = timing.compile_ns.map(|n| n.to_string()).unwrap_or_default();
        let row = match result {
            Ok(usage) => {
                let counters = match usage {
                    Some((fuel, live)) => format!("{fuel}\t{live}"),
                    None => "\t".to_owned(),
                };
                self.validated += 1;
                let execution = timing.execute_ns.map(|n| n.to_string()).unwrap_or_default();
                format!("{suite}\t{name}\tPASS\t{size}\t{elapsed}\t{execution}\t{counters}\t{note}")
            }
            Err(reason) => {
                let reason = reason.replace(['\n', '\r', '\t'], " ");
                format!("{suite}\t{name}\tFAIL\t{size}\t{elapsed}\t\t\t\t{reason}")
            }
        };
        writeln!(self.output, "{row}").unwrap();
        println!("{row}");
    }

    /// Check coverage against the declared inventory and verdicts.
    ///
    /// # Panics
    /// Measurements are missing or did not pass.
    pub fn finish(self) {
        assert_eq!(self.cases.len(), self.count, "incomplete inventory");
        println!(
            "{}: {} of {} validated",
            self.name, self.validated, self.count
        );
        assert_eq!(self.validated, self.count, "missing results in metrics.tsv");
    }

    fn record_limits(&mut self, name: &str) {
        write!(self.limits, "{name}").unwrap();
        for &resource in Resource::ALL {
            match self.policy.limit(resource) {
                Limit::Finite(n) => write!(self.limits, "\t{n}"),
                Limit::Unlimited => write!(self.limits, "\tunlimited"),
            }
            .unwrap();
        }
        writeln!(self.limits).unwrap();
    }
}

#[derive(Default)]
pub struct Timing {
    pub compile_ns: Option<u128>,
    pub execute_ns: Option<u128>,
}

/// The module arena belongs to one sample. It must outlive both the bridge
/// that borrows it and the JavaScript realm that uses the bridge.
pub struct Arena(Wasm);

impl Arena {
    pub fn host<'a>(&'a self, assets: &'a [Vec<u8>], policy: &'a Policy) -> ScriptHost<'a> {
        // Date comparisons in validator.js require a contemporary reference time.
        const JAN_1_2020_UTC: i64 = 1_577_836_800_000;
        ScriptHost {
            js: Javascript::for_sample(&self.0, TickClock::new(JAN_1_2020_UTC), assets),
            policy,
            wasm: !assets.is_empty(),
        }
    }
}

impl Default for Arena {
    fn default() -> Self {
        let mut wasm = Wasm::default();
        wasm.local.capacity_bytes = usize::MAX;
        Self(wasm)
    }
}

pub struct ScriptHost<'w> {
    js: Javascript<'w>,
    policy: &'w Policy,
    wasm: bool,
}

pub struct Outcome<'h, 'w> {
    host: &'h ScriptHost<'w>,
    completion: Completion<'h, 'w>,
}

impl<'w> ScriptHost<'w> {
    pub fn source<'a>(&'a self, text: &'a str) -> Source<'a, Javascript<'w>> {
        Source {
            host: &self.js,
            text,
            options: CompileOptions::default(),
            policy: self.policy,
        }
    }

    /// # Errors
    /// If realm setup, execution or job drain fails.
    pub fn execute(&self, program: &Code) -> Result<Outcome<'_, 'w>, String> {
        let completion = if self.wasm {
            profile_execute_wasm(&self.js, self.policy, program)?
        } else {
            profile_execute(&self.js, self.policy, program)?
        };
        Ok(Outcome {
            host: self,
            completion,
        })
    }
}

impl Outcome<'_, '_> {
    /// # Errors
    /// If the guest's check didn't pass, a rejection went unhandled or a
    /// Wasm workload completed without running any Wasm.
    pub fn check(self) -> Result<(usize, usize), String> {
        let (realm, value) = self.completion;
        let (fuel, live) = checked(&realm, value)?;
        if !self.host.wasm {
            return Ok((fuel, live));
        }
        let guard = self
            .host
            .js
            .bridge
            .lock()
            .map_err(|_| "poisoned Wasm bridge")?;
        let (wasm_fuel, wasm_live) = guard
            .as_ref()
            .and_then(jillclimb_extension_wasm::Bridge::usage)
            .ok_or("no Wasm execution")?;
        Ok((fuel + wasm_fuel, live + wasm_live))
    }
}

pub fn run_suite() {
    let corpus = Corpus::open();
    run_fixed(
        &corpus.name,
        corpus.cases.iter(),
        |entry| &entry.name,
        |suite, entry| {
            suite.run_script(&entry.name, &entry.load());
        },
    );
}

/// Record a shard's exact schedule before opening a worker or loading case
/// bytes. A dry run stops here, without creating any score files.
///
/// # Panics
/// If the schedule is invalid, a case doesn't pass, or reporting fails.
pub fn run_fixed<T>(
    label: &str,
    cases: impl ExactSizeIterator<Item = T>,
    name: impl Fn(&T) -> &str,
    mut measure: impl FnMut(&mut Suite, T),
) {
    let directory = PathBuf::from(env::var_os("TEST_UNDECLARED_OUTPUTS_DIR").unwrap());
    let order = PLAN.order.unwrap_or_default();
    let rows = PLAN.fixed(cases, &name);
    let dry = dry_run();
    let selection = PLAN.selection().unwrap_or_else(|| "*".into());
    println!("{label} order={order} cases={selection}");
    fs::write(directory.join("order.txt"), order.to_string()).unwrap();
    let mut plan = File::create(directory.join("plan.tsv")).unwrap();
    writeln!(plan, "step\tcase").unwrap();
    let mut count = 0;
    for (entry, selected) in &rows {
        if *selected {
            count += 1;
            writeln!(plan, "{count}\t{}", name(entry)).unwrap();
            if dry {
                println!("{count}\t{}", name(entry));
            }
        }
    }
    if dry {
        println!("dry run, {count} cases planned");
        return;
    }
    let mut suite = Suite::new(label, count);
    for (case, selected) in rows {
        if selected {
            measure(&mut suite, case);
        } else {
            writeln!(
                suite.output,
                "{label}\t{}\tFILTERED\t\t\t\t\t\t",
                name(&case)
            )
            .unwrap();
        }
    }
    suite.finish();
    // The code_mode report requires this final marker to reject incomplete runs.
    fs::write(directory.join("selection.txt"), selection).unwrap();
}

/// Run the same checked sample in the profiler's worker without reading the wall clock.
///
/// # Errors
/// Returns the phase and failure if the workload does not complete successfully.
pub fn profile(source: &str, assets: &[Vec<u8>]) -> Result<(usize, usize), String> {
    measure(source, assets, &Policy::permissive(), None)
}

fn measure(
    source: &str,
    assets: &[Vec<u8>],
    policy: &Policy,
    mut timing: Option<&mut Timing>,
) -> Result<(usize, usize), String> {
    let arena = Arena::default();
    let host = arena.host(assets, policy);
    let start = timing.as_ref().map(|_| Instant::now());
    let program = profile_compile(&host.source(source)).map_err(|e| {
        assert!(!matches!(e, CompileError::Fault(Fault::Host(_))), "{e}");
        format!("compile: {e}")
    })?;
    if let Some(t) = &mut timing {
        t.compile_ns = start.map(|s| s.elapsed().as_nanos());
    }

    let start = timing.as_ref().map(|_| Instant::now());
    let outcome = host.execute(&program)?;
    if let Some(t) = timing {
        t.execute_ns = start.map(|s| s.elapsed().as_nanos());
    }
    outcome.check()
}

fn checked(
    realm: &Realm<'_, Javascript<'_>>,
    value: ValueHandle,
) -> Result<(usize, usize), String> {
    // Sample at the same boundary as execution time, before the host inspects
    // the result and scans the heap for unhandled rejections.
    let fuel = realm.used(Resource::Fuel).unwrap();
    let live_bytes = realm.used(Resource::MemoryBytes).unwrap();
    let completed = match value {
        ValueHandle::Object(id) => realm.promise_result(id).map_err(|e| describe(realm, e))?,
        other => Some(other),
    };
    match completed {
        None => return Err("pending promise".into()),
        Some(ValueHandle::Boolean(true)) => {}
        Some(ValueHandle::Boolean(false)) => return Err("failed result check".into()),
        Some(_) => return Err("missing completion signal".into()),
    }
    if realm.has_unhandled_rejection().map_err(execution_error)? {
        return Err("unhandled rejection".into());
    }
    Ok((fuel, live_bytes))
}

// Callgrind toggles collection on entry and return. Keep these symbols
// synchronous so their call trees include every poll, through verification
// and the last ready job, but exclude final observation and teardown.
#[inline(never)]
fn profile_compile(source: &Source<'_, Javascript<'_>>) -> Result<Code, CompileError<Error>> {
    source.compile()
}

#[inline(never)]
fn profile_execute<'h, 'w>(
    host: &'h Javascript<'w>,
    policy: &Policy,
    program: &Code,
) -> Result<Completion<'h, 'w>, String> {
    execute(Realm::new(host, policy), program)
}

#[inline(never)]
fn profile_execute_wasm<'h, 'w>(
    host: &'h Javascript<'w>,
    policy: &Policy,
    program: &Code,
) -> Result<Completion<'h, 'w>, String> {
    let realm = run(jillclimb_extension_wasm::realm(host, policy, SERVICE))
        .map_err(|e| format!("Wasm setup: {e:?}"))?;
    run(realm.install(
        None,
        "__asset",
        HostBinding::Function {
            arity: 2,
            service: ASSET,
        },
    ))
    .map_err(execution_error)?;
    execute(realm, program)
}

fn execute<'h, 'w>(
    realm: Realm<'h, Javascript<'w>>,
    program: &Code,
) -> Result<Completion<'h, 'w>, String> {
    let value = run(realm.execute_value(program)).map_err(|e| describe(&realm, e))?;
    let result = realm.retain(value).map_err(execution_error)?;
    while run(realm.run_next_job()).map_err(|e| describe(&realm, e))? {}
    let value = realm.value_handle(&result).map_err(execution_error)?;
    drop(result);
    Ok((realm, value))
}

fn describe(realm: &Realm<'_, Javascript<'_>>, error: ExecutionError<Error>) -> String {
    if let ExecutionError::Exception(value) = error
        && let ValueHandle::String(id) = value
        && let Ok(text) = realm.with_string(id, String::from_utf16_lossy)
    {
        return format!("execute: {text}").replace(['\n', '\r', '\t'], " ");
    }
    execution_error(error)
}

fn execution_error(error: ExecutionError<Error>) -> String {
    assert!(
        !matches!(
            error,
            ExecutionError::Busy | ExecutionError::Fault(Fault::Host(_))
        ),
        "{error}"
    );
    format!("execute: {error}")
}
