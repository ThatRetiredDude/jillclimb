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

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

use jillclimb::{
    CompileError, CompileOptions, ExecutionError, Fault, HostBinding, Limit, Policy, Program,
    Realm, Resource, ValueHandle, compile,
};
use jillclimb_callgrind::Profiler;
use jillclimb_immediate_executor::run;
use jillclimb_tick_clock::TickClock;
use jillclimb_wasm_js_host::{ASSET, Error, Javascript, SERVICE, Wasm};

pub struct Suite {
    name: String,
    count: usize,
    fixtures: BTreeMap<String, PathBuf>,
    cases: BTreeSet<String>,
    selected: Option<BTreeSet<String>>,
    output: File,
    limits: File,
    policy: Policy,
    profiler: Option<Profiler>,
    validated: usize,
    required: usize,
    shard: usize,
    shards: usize,
}

impl Suite {
    /// Create the per-case reports and read the primary fixture inventory.
    ///
    /// # Panics
    /// The Bazel environment, primary manifest or output directory is invalid.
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
        let (shard, shards) = match std::env::var_os("TEST_SHARD_STATUS_FILE") {
            Some(path) => {
                let index = std::env::var("TEST_SHARD_INDEX").unwrap().parse().unwrap();
                let total = std::env::var("TEST_TOTAL_SHARDS").unwrap().parse().unwrap();
                assert!(index < total && total <= count);
                File::create(path).unwrap();
                (index, total)
            }
            None => (0, 1),
        };
        let mut suite = Self {
            name: name.to_owned(),
            count,
            fixtures: BTreeMap::new(),
            cases: BTreeSet::new(),
            selected: std::env::var_os("BENCH_CASE").map(|value| {
                value
                    .to_str()
                    .unwrap()
                    .split(',')
                    .map(str::to_owned)
                    .collect()
            }),
            output,
            limits,
            policy: Policy::permissive(),
            profiler: Profiler::from_env(&output_dir).expect("Callgrind setup failed"),
            validated: 0,
            required: 0,
            shard,
            shards,
        };
        suite.add_manifest(std::env::var_os("MANIFEST").unwrap());
        suite
    }

    /// Register a pinned fixture set.
    ///
    /// # Panics
    /// The manifest is unreadable, malformed or repeats an existing path.
    pub fn add_manifest(&mut self, manifest: impl AsRef<Path>) {
        let manifest = manifest.as_ref();
        let root = manifest.parent().unwrap();
        for row in std::fs::read_to_string(manifest).unwrap().lines() {
            let (path, _) = row.split_once('\t').unwrap();
            assert!(
                self.fixtures
                    .insert(path.to_owned(), root.join(path))
                    .is_none(),
                "duplicate {path}"
            );
        }
    }

    /// Read an inert UTF-8 fixture selected from a pinned manifest.
    ///
    /// # Panics
    /// The file is absent, unreadable or not in the inventory.
    pub fn read(&self, path: &str) -> String {
        std::fs::read_to_string(&self.fixtures[path]).expect("could not read fixture")
    }

    /// Read a binary asset from a pinned manifest.
    ///
    /// # Panics
    /// The file is absent, unreadable or not in the inventory.
    pub fn read_bytes(&self, path: &str) -> Vec<u8> {
        std::fs::read(&self.fixtures[path]).expect("could not read fixture")
    }

    pub fn is_selected(&self, case: &str) -> bool {
        self.cases.len() % self.shards == self.shard
            && self
                .selected
                .as_ref()
                .is_none_or(|names| names.contains(case))
    }

    /// Record measurements or a failure for one fixed workload.
    ///
    /// # Panics
    /// Case names repeat or host storage or file I/O fails.
    pub fn run(&mut self, name: &str, files: &[&str], prefix: &str, suffix: &str) {
        self.run_with_note(name, files, prefix, suffix, "");
    }

    /// Record a measurement and identify an adaptation in the results.
    ///
    /// # Panics
    /// Case names repeat or host storage or file I/O fails.
    pub fn run_with_note(
        &mut self,
        name: &str,
        files: &[&str],
        prefix: &str,
        suffix: &str,
        note: &str,
    ) {
        if !self.select(name) {
            return;
        }
        let mut source = String::from(prefix);
        for path in files {
            source.push('\n');
            source.push_str(&self.read(path));
        }
        source.push('\n');
        source.push_str(suffix);

        self.record(name, &source, &[], note);
    }

    /// Run a script with the Wasm extension and named, pinned byte buffers.
    ///
    /// # Panics
    /// A fixture is missing, malformed or cannot be loaded.
    pub fn run_wasm(&mut self, name: &str, script: &str, files: &[(&str, &str)], note: &str) {
        use std::fmt::Write as _;
        if !self.select(name) {
            return;
        }
        assert!(!files.is_empty());
        let mut assets = Vec::new();
        let mut source = String::from(include_str!("lib_cases/assets.raw.js"));
        for &(key, path) in files {
            let bytes = self.read_bytes(path);
            let bytes = if path.ends_with(".z") {
                miniz_oxide::inflate::decompress_to_vec_zlib(&bytes).expect("invalid deflate asset")
            } else {
                bytes
            };
            writeln!(
                source,
                include_str!("lib_cases/asset.js.in"),
                bytes.len(),
                assets.len(),
                key = key
            )
            .unwrap();
            assets.push(bytes);
        }
        source.push_str(include_str!("lib_cases/unknown_asset.raw.js"));
        source.push_str(script);
        self.record(name, &source, &assets, note);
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
            &Path,
            Option<&mut Profiler>,
            &mut Timing,
        ) -> Result<Option<(usize, usize)>, String>,
    ) {
        if !self.select(name) {
            return;
        }
        let mut timing = Timing::default();
        let result = measure(&self.fixtures[name], self.profiler.as_mut(), &mut timing);
        if matches!(result, Ok(Some(_))) {
            self.record_limits(name);
        }
        self.publish(name, size, note, timing, result);
    }

    fn record(&mut self, name: &str, source: &str, assets: &[Vec<u8>], note: &str) {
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
    /// The inventory or selection is invalid, or the required results are missing.
    pub fn finish(self) {
        assert_eq!(self.cases.len(), self.count, "incomplete inventory");
        if let Some(selected) = self.selected {
            for name in &selected {
                assert!(self.cases.contains(name), "unknown case {name}");
            }
        } else {
            assert!(self.required > 0, "empty benchmark shard");
        }
        println!(
            "{}: {} of {} validated",
            self.name, self.validated, self.required
        );
        assert_eq!(
            self.validated, self.required,
            "missing results in metrics.tsv"
        );
    }

    fn select(&mut self, name: &str) -> bool {
        let in_shard = self.cases.len() % self.shards == self.shard;
        let selected = self.is_selected(name);
        assert!(self.cases.insert(name.to_owned()), "duplicate {name}");
        if !in_shard {
            return false;
        }
        if !selected {
            writeln!(self.output, "{}\t{name}\tFILTERED\t\t\t\t\t\t", self.name).unwrap();
            return false;
        }
        self.required += 1;
        true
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
    // Date comparisons in validator.js require a contemporary reference time.
    const JAN_1_2020_UTC: i64 = 1_577_836_800_000;
    let mut wasm = Wasm::default();
    wasm.local.capacity_bytes = usize::MAX;
    let host = Javascript::for_sample(&wasm, TickClock::new(JAN_1_2020_UTC), assets);
    let start = timing.as_ref().map(|_| Instant::now());
    let program = profile_compile(&host, source, policy).map_err(|e| {
        assert!(!matches!(e, CompileError::Fault(Fault::Host(_))), "{e}");
        format!("compile: {e}")
    })?;
    if let Some(t) = &mut timing {
        t.compile_ns = start.map(|s| s.elapsed().as_nanos());
    }

    let start = timing.as_ref().map(|_| Instant::now());
    let (realm, value) = if assets.is_empty() {
        profile_execute(&host, policy, &program)?
    } else {
        profile_execute_wasm(&host, policy, &program)?
    };
    if let Some(t) = timing {
        t.execute_ns = start.map(|s| s.elapsed().as_nanos());
    }
    let (fuel, live) = checked(&realm, value)?;
    if assets.is_empty() {
        return Ok((fuel, live));
    }
    let guard = host.bridge.lock().unwrap();
    let (wasm_fuel, wasm_live) = guard
        .as_ref()
        .and_then(jillclimb_extension_wasm::Bridge::usage)
        .ok_or("no Wasm execution")?;
    Ok((fuel + wasm_fuel, live + wasm_live))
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
fn profile_compile(
    host: &Javascript<'_>,
    source: &str,
    policy: &Policy,
) -> Result<Program<Vec<u8>>, CompileError<Error>> {
    run(compile(host, source, CompileOptions::default(), policy))
}

#[inline(never)]
fn profile_execute<'h, 'w>(
    host: &'h Javascript<'w>,
    policy: &Policy,
    program: &Program<Vec<u8>>,
) -> Result<(Realm<'h, Javascript<'w>>, ValueHandle), String> {
    execute(Realm::new(host, policy), program)
}

#[inline(never)]
fn profile_execute_wasm<'h, 'w>(
    host: &'h Javascript<'w>,
    policy: &Policy,
    program: &Program<Vec<u8>>,
) -> Result<(Realm<'h, Javascript<'w>>, ValueHandle), String> {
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
    program: &Program<Vec<u8>>,
) -> Result<(Realm<'h, Javascript<'w>>, ValueHandle), String> {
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
