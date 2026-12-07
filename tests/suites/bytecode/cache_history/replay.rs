//! Replay typed cache records from unchanged historical compilers.
//! See `SHA256SUMS` for the original producers and the JC1 fixture format.
//! The replay does not use the compiler to reconstruct historical inputs.
//! Every Bazel shard checks the complete writer inventories and regressions.
//! Only the repeated imports and executions are partitioned. Check both
//! `replay.tsv` files and the test status of every shard for completion.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet, TryReserveError};
use std::convert::Infallible;
use std::ffi::OsStr;
use std::fmt::Write;
use std::fs::File;
use std::io::Write as _;
use std::path::PathBuf;
use std::pin::pin;
use std::slice::Iter;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::bytecode::{
    BYTECODE_VERSION, BytecodeError, CodeRecord, CodeStep, CodeUpgrade, ImportPhase, Instruction,
    Layout, Sections,
};
use jillclimb_interpreter::{
    CacheError, CacheHeader, CacheReader, CacheRecord, Capability, CompileOptions, DynamicRequest,
    ErrorKind, ExecutionError, ExtensionHost, Fault, Goal, Host, HostBinding, Limit, ModuleKey,
    ModuleLoader, ModuleRequest, ModuleResolution, ModuleSlot, Policy, Program, Realm, Resource,
    Runtime, Value, compile, export_cache, import_cache,
};
use jillclimb_records::{
    CONSTANT_BYTES, ConstantId, Declaration, Encoding, FUNCTION_BYTES, INSTRUCTION_BYTES,
    MODULE_ENTRY_BYTES,
};
use jillclimb_sha256::Sha256;
use jillclimb_snapshot_examples::{Encoding as SnapshotEncoding, Output};

const PROGRAMS: Corpus = Corpus {
    directory: "",
    cases: include_str!("cases.tsv"),
    headers: include_str!("headers.tsv"),
    bodies: include_str!("bodies.tsv"),
    digests: include_str!("SHA256SUMS"),
    count: 380,
};
const PARAMETERS: Corpus = Corpus {
    directory: "parameters",
    cases: include_str!("parameters/cases.tsv"),
    headers: include_str!("parameters/headers.tsv"),
    bodies: include_str!("parameters/bodies.tsv"),
    digests: include_str!("parameters/SHA256SUMS"),
    count: 395,
};

struct Corpus {
    directory: &'static str,
    cases: &'static str,
    headers: &'static str,
    bodies: &'static str,
    digests: &'static str,
    count: usize,
}

#[derive(Clone, Copy)]
struct Case {
    name: &'static str,
    source: &'static str,
    options: CompileOptions,
    follow: Option<&'static str>,
}

impl Case {
    fn find(corpus: &Corpus, name: &str) -> Self {
        for line in corpus.cases.lines() {
            let mut f = line.split('\t');
            let key = f.next().unwrap();
            if key == name {
                let options = options(f.next().unwrap());
                let source = f.next().unwrap();
                let follow = f.next();
                assert_eq!(f.next(), None);
                return Self {
                    name: key,
                    source,
                    options,
                    follow,
                };
            }
        }
        panic!("unknown program {name}");
    }

    fn execute(&self, code: &Program<Vec<u8>>, policy: &Policy) -> Completion {
        let realm = Realm::new(&Local, policy);
        let first = execute(&realm, code);
        if self.name == "import" {
            // An embedder must grant module loading independently of any cache.
            assert!(matches!(
                first,
                Err(ExecutionError::Fault(Fault::MissingCapability(
                    Capability::ModuleLoader
                )))
            ));
            return Completion::MissingModuleGrant;
        }
        let expected = if self.options.goal == Goal::Module {
            Value::Undefined
        } else {
            Value::Boolean(true)
        };
        let value = first.unwrap();
        assert_eq!(value, expected, "{}", self.name);
        if self.name == "host" {
            let granted = Realm::new(&Local, policy);
            run(granted.install(None, "external", HostBinding::Object)).unwrap();
            assert_eq!(execute(&granted, code).unwrap(), Value::Boolean(false));
            assert_eq!(execute(&realm, code).unwrap(), Value::Boolean(true));
        }
        if matches!(self.name, "async" | "promise") {
            assert!(next_job(&realm));
        }
        assert!(!next_job(&realm));
        if let Some(source) = self.follow {
            let check = run(compile(&Local, source, CompileOptions::default(), policy)).unwrap();
            assert_eq!(
                execute(&realm, &check).unwrap(),
                Value::Boolean(true),
                "{}",
                self.name
            );
        }
        match value {
            Value::Boolean(true) => Completion::True,
            Value::Undefined => Completion::Undefined,
            unexpected => panic!("unexpected completion {unexpected:?}"),
        }
    }
}

#[derive(Debug)]
enum Completion {
    True,
    Undefined,
    MissingModuleGrant,
}

struct Fixture {
    case: Case,
    work: usize,
    bytes: usize,
    header: CacheHeader,
    records: Vec<CacheRecord<'static>>,
}

impl Fixture {
    fn decode(corpus: &Corpus, prefix: &str, suffix: &'static str) -> Self {
        let mut f = prefix.split('\t');
        assert_eq!(f.next(), Some("JC1"));
        let case = Case::find(corpus, f.next().unwrap());
        let work = f.next().unwrap().parse().unwrap();
        let bytes = f.next().unwrap().parse().unwrap();
        let version = f.next().unwrap().parse().unwrap();
        let options = options(f.next().unwrap());
        let source_bytes = f.next().unwrap().parse().unwrap();
        let mut count = || f.next().unwrap().parse().unwrap();
        let layout = Layout {
            registers: count(),
            constants: count(),
            instructions: count(),
        };
        let sections = Sections {
            text_units: count(),
            functions: count(),
            module_entries: count(),
        };
        assert_eq!(f.next(), None);
        assert_eq!(case.options, options);
        assert_eq!(source_bytes, case.source.len());
        assert_eq!(layout.byte_len(source_bytes, sections), Some(bytes));
        assert!(work >= layout.minimum_work(sections, options.goal).unwrap());
        let header = CacheHeader {
            version,
            options,
            source_bytes,
            layout,
            sections,
        };
        let mut data = suffix.split('\t');
        let source = data.next().unwrap();
        assert_eq!(source, case.source);
        let mut records = vec![
            CacheRecord::Header(header),
            CacheRecord::Source(source.as_bytes()),
        ];
        for field in data {
            let (tag, hex) = field.split_at(1);
            records.push(match tag {
                "u" => {
                    assert_eq!(hex.len(), 4);
                    CacheRecord::Unit(u16::from_str_radix(hex, 16).unwrap())
                }
                "c" => CacheRecord::Constant(decode::<CONSTANT_BYTES, _>(hex)),
                "f" => CacheRecord::Function(decode::<FUNCTION_BYTES, _>(hex)),
                "m" => CacheRecord::ModuleEntry(decode::<MODULE_ENTRY_BYTES, _>(hex)),
                "i" => CacheRecord::Instruction(decode::<INSTRUCTION_BYTES, _>(hex)),
                _ => panic!("unexpected JC1 tag {tag}"),
            });
        }
        Self {
            case,
            work,
            bytes,
            header,
            records,
        }
    }

    fn load(&self, records: &[CacheRecord<'static>], policy: &Policy) -> Program<Vec<u8>> {
        run(import_cache(
            &Local,
            self.case.source,
            self.case.options,
            policy,
            &mut Tape(records.iter()),
        ))
        .unwrap_or_else(|error| panic!("v{} {}: {error:?}", self.header.version, self.case.name))
    }

    /// Old import records had no selector. Only the evaluation phase
    /// can cross the first upgrade from either of those schemas.
    fn check_import_phases(&self) {
        let step = match self.header.version {
            12 => CodeStep::AssignmentTargets,
            13 => CodeStep::ScriptScopes,
            _ => panic!("unexpected import fixture"),
        };
        let expected = step.incompatible(CodeRecord::Instruction);
        for phase in [ImportPhase::Source, ImportPhase::Deferred] {
            let mut forged = self.records.clone();
            let mut changed = 0;
            for record in &mut forged {
                if let CacheRecord::Instruction(Instruction::ImportCall { phase: tag, .. }) = record
                {
                    assert_eq!(*tag, ImportPhase::Evaluation);
                    *tag = phase;
                    changed += 1;
                }
            }
            assert_eq!(changed, 1);
            for policy in [Policy::default(), Policy::permissive()] {
                let result = run(pin!(import_cache(
                    &Local,
                    self.case.source,
                    self.case.options,
                    &import_policy(&policy),
                    &mut Tape(forged.iter()),
                )));
                assert!(matches!(result, Err(CacheError::Migration(cause)) if cause == expected));
            }
        }
    }

    /// Identify the changed records from the actual writers bracketing v7.
    fn parameter_edits(&self, next: &Self) -> Vec<usize> {
        assert_eq!(self.header.version, 6);
        assert_eq!(
            next.header,
            CacheHeader {
                version: 7,
                ..self.header
            }
        );
        assert_eq!(self.records.len(), next.records.len());
        let mut edits = Vec::new();
        for (index, row) in self.records.iter().enumerate().skip(1) {
            let after = next.records[index];
            if *row == after {
                continue;
            }
            let CacheRecord::Instruction(Instruction::StoreName {
                name,
                src,
                strict: false,
            }) = *row
            else {
                panic!("unexpected change in {}", self.case.name);
            };
            assert_eq!(
                after,
                CacheRecord::Instruction(Instruction::StoreName {
                    name,
                    src,
                    strict: true
                })
            );
            assert!(matches!(self.records[index - 1], CacheRecord::Instruction(
                Instruction::Argument { dst, .. }
            ) if dst == src));
            edits.push(index);
        }
        edits
    }

    fn replay(
        &self,
        policy: &Policy,
        mut check_step: impl FnMut(CodeStep, &mut [CacheRecord<'static>]),
        mut record: impl FnMut(&str, u32, &Policy, Completion),
    ) {
        let plan = CodeUpgrade::cache(self.header.version).unwrap();
        let case = self.case;
        let import = import_policy(policy);
        let code = self.load(&self.records, &import);
        assert_eq!(code.byte_len(), self.bytes);
        record(
            "direct",
            self.header.version,
            policy,
            case.execute(&code, policy),
        );
        let trusted = Policy::permissive();
        let reused = run(import_cache(
            &Local,
            case.source,
            case.options,
            &import_policy(&trusted),
            &mut export_cache(&code),
        ))
        .unwrap();
        assert_eq!(code.verify_work(), reused.verify_work());
        record(
            "reused",
            BYTECODE_VERSION,
            &trusted,
            case.execute(&reused, &trusted),
        );
        let mut staged = self.records.clone();
        for &step in plan.steps() {
            advance(&mut staged, step);
            check_step(step, &mut staged);
            if step == CodeStep::ScriptScopes {
                expected_scope_edits(case.name, &mut staged);
            }
            let next = self.load(&staged, &import);
            let mut expected = export_cache(&code);
            let mut actual = export_cache(&next);
            while let Some(row) = expected.next_record().unwrap() {
                assert_eq!(Some(row), actual.next_record().unwrap());
            }
            assert_eq!(actual.next_record().unwrap(), None);
            record("edge", step.to(), policy, case.execute(&next, policy));
        }
        let mut exported = export_cache(&reused);
        for row in &staged {
            assert_eq!(exported.next_record().unwrap(), Some(*row));
        }
        assert_eq!(exported.next_record().unwrap(), None);
        assert!(matches!(staged[0], CacheRecord::Header(h) if h.version == BYTECODE_VERSION));
    }
}

#[derive(Debug, Eq, PartialEq)]
struct Shard {
    index: usize,
    total: usize,
}

impl Shard {
    fn parse(total: Option<&OsStr>, index: Option<&OsStr>, path: Option<&OsStr>) -> Option<Self> {
        // A direct, unsharded replay must run every fixture.
        if total.is_none() && index.is_none() && path.is_none() {
            return Some(Self { index: 0, total: 1 });
        }
        let text = index?.to_str()?;
        let index: usize = text.parse().ok()?;
        if total? != "8" || index >= 8 || text != index.to_string() || path?.is_empty() {
            return None;
        }
        Some(Self { index, total: 8 })
    }

    fn current() -> Self {
        let total = std::env::var_os("TEST_TOTAL_SHARDS");
        let index = std::env::var_os("TEST_SHARD_INDEX");
        let path = std::env::var_os("TEST_SHARD_STATUS_FILE");
        let shard = Self::parse(total.as_deref(), index.as_deref(), path.as_deref())
            .expect("invalid cache history shard");
        if let Some(path) = path {
            File::options()
                .append(true)
                .create(true)
                .open(path)
                .unwrap()
                .set_modified(SystemTime::now())
                .unwrap();
        }
        shard
    }
}

/// Assign a stable ordinal to each writer and case. Publish the observations
/// only after all selected replay assertions and corpus checks have returned.
struct Replays {
    shard: Shard,
    seen: BTreeSet<(&'static str, &'static str)>,
    completed: usize,
    rows: String,
}

impl Replays {
    fn new() -> Self {
        Self {
            shard: Shard::current(),
            seen: BTreeSet::new(),
            completed: 0,
            rows: String::from(
                "ordinal\tcase\tlabel\tpreset\top\tinput_version\tactive_policy\tresult\n",
            ),
        }
    }

    fn visit(
        &mut self,
        writer: &'static str,
        fixture: &Fixture,
        policies: &[Policy],
        mut check_step: impl FnMut(CodeStep, &mut [CacheRecord<'static>]),
    ) {
        let case = fixture.case.name;
        let ordinal = self.seen.len();
        assert!(self.seen.insert((writer, case)));
        if ordinal % self.shard.total != self.shard.index {
            return;
        }
        let plan = CodeUpgrade::cache(fixture.header.version).unwrap();
        for policy in policies {
            let mut operations = 0;
            let preset = Self::preset(policy);
            fixture.replay(policy, &mut check_step, |op, version, active, result| {
                let active = Self::preset(active);
                writeln!(
                    self.rows,
                    "{ordinal}\t{case}\t{writer}\t{preset}\t{op}\t{version}\t{active}\t{result:?}"
                )
                .unwrap();
                operations += 1;
            });
            assert_eq!(operations, plan.steps().len() + 2);
        }
        self.completed += 1;
    }

    fn preset(policy: &Policy) -> &'static str {
        if *policy == Policy::default() {
            return "default";
        }
        assert_eq!(*policy, Policy::permissive());
        "permissive"
    }

    fn finish(self, corpus: &Corpus) {
        assert_eq!(self.seen.len(), corpus.count);
        let ordinals = (self.shard.index..corpus.count).step_by(self.shard.total);
        assert_eq!(self.completed, ordinals.count());
        let path = PathBuf::from(std::env::var_os("TEST_UNDECLARED_OUTPUTS_DIR").unwrap())
            .join(corpus.directory)
            .join("replay.tsv");
        File::create_new(path)
            .unwrap()
            .write_all(self.rows.as_bytes())
            .unwrap();
    }
}

struct Tape<'a>(Iter<'a, CacheRecord<'static>>);

impl CacheReader for Tape<'_> {
    type Error = Infallible;

    fn next_record(&mut self) -> Result<Option<CacheRecord<'_>>, Infallible> {
        Ok(self.0.next().copied())
    }
}

struct ImportHost {
    enabled: AtomicBool,
    called: AtomicBool,
    reply: ModuleResolution,
}

impl ImportHost {
    fn new(enabled: bool, reply: ModuleResolution) -> Self {
        Self {
            enabled: AtomicBool::new(enabled),
            called: AtomicBool::new(false),
            reply,
        }
    }

    fn restore(
        &self,
        live: &Realm<'_, Self>,
        policy: &Policy,
        encoding: SnapshotEncoding,
    ) -> Realm<'_, Self> {
        let mut out = Output::new(encoding);
        let saved = live.snapshot(&mut out).unwrap();
        run(pin!(Realm::restore(self, policy, &saved, &mut out.input()))).unwrap()
    }

    fn load_module(&self, realm: &Realm<'_, Self>, registry: &[Program<Vec<u8>>]) {
        assert!(!self.called.load(Ordering::Relaxed));
        assert!(run(pin!(realm.run_next_module_job(registry, self))).unwrap());
        assert!(self.called.load(Ordering::Relaxed));
    }

    fn compare_restore(
        &self,
        policy: &Policy,
        encoding: SnapshotEncoding,
        code: Program<Vec<u8>>,
        registry: &[Program<Vec<u8>>],
        check: &Program<Vec<u8>>,
    ) {
        let live = Realm::new(self, policy);
        assert_eq!(execute(&live, &code).unwrap(), Value::Boolean(true));
        drop(code);
        let other = Self::new(false, self.reply);
        let restored = other.restore(&live, policy, encoding);
        assert!(matches!(
            restored.pending_module(|_| panic!("missing grant")),
            Err(ExecutionError::Fault(Fault::MissingCapability(
                Capability::ModuleLoader
            )))
        ));
        other.enabled.store(true, Ordering::Relaxed);
        let pending = run(compile(
            &Local,
            "rejected",
            CompileOptions::default(),
            policy,
        ))
        .unwrap();
        for (realm, services) in [(&live, self), (&restored, &other)] {
            services.load_module(realm, registry);
            // The delivery settles the import. Its reaction runs next.
            assert!(next_job(realm));
            assert_eq!(execute(realm, &pending).unwrap(), Value::Boolean(false));
            assert!(next_job(realm));
            assert!(!next_job(realm));
            assert_eq!(execute(realm, check).unwrap(), Value::Boolean(true));
        }
        let mut left = Output::new(encoding);
        let mut right = Output::new(encoding);
        let a = live.snapshot(&mut left).unwrap();
        let b = restored.snapshot(&mut right).unwrap();
        assert_eq!(left.bytes(), right.bytes());
        for &resource in Resource::ALL {
            assert_eq!(a.budget().used(resource), b.budget().used(resource));
        }
    }
}

impl Host for ImportHost {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        false
    }

    fn allow_dynamic_import(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }
}

impl ExtensionHost for ImportHost {}
jillclimb_host::implement_storage!(ImportHost);

impl ModuleLoader for ImportHost {
    type Error = TryReserveError;
    type ModuleBuffer = Vec<ModuleSlot>;

    async fn module_buffer(&self, slots: usize) -> Result<Self::ModuleBuffer, Self::Error> {
        jillclimb_host::storage(slots)
    }

    async fn resolve(
        &self,
        _: ModuleKey,
        _: ModuleRequest<'_>,
    ) -> Result<ModuleResolution, Self::Error> {
        panic!("no static dependencies")
    }

    async fn resolve_dynamic(
        &self,
        request: DynamicRequest<'_>,
    ) -> Result<ModuleResolution, Self::Error> {
        assert!(self.allow_dynamic_import());
        assert!(!self.called.swap(true, Ordering::Relaxed));
        assert!(
            request
                .specifier()
                .iter()
                .copied()
                .eq("missing".encode_utf16())
        );
        assert_eq!(
            request.referrer().source(),
            Some(Case::find(&PROGRAMS, "import").source)
        );
        Ok(self.reply)
    }
}

// Construct and pin one execution future at a time. In debug builds,
// the host otherwise reserves a separate native stack slot per call.
fn execute<H>(
    realm: &Realm<'_, H>,
    code: &Program<Vec<u8>>,
) -> Result<Value, ExecutionError<H::Error>>
where
    H: Runtime,
{
    run(pin!(realm.execute(code)))
}

fn next_job<H>(realm: &Realm<'_, H>) -> bool
where
    H: Runtime<Error = TryReserveError>,
{
    run(pin!(realm.run_next_job())).unwrap()
}

fn import_policy(policy: &Policy) -> Policy {
    let mut load = policy.clone();
    load.set(Resource::ParseWork, Limit::Finite(0));
    load.set(Resource::CompileWork, Limit::Finite(0));
    load
}

fn options(mode: &str) -> CompileOptions {
    match mode {
        "strict" => CompileOptions {
            goal: Goal::Script,
            strict: true,
        },
        "script" => CompileOptions::default(),
        "module" => CompileOptions {
            goal: Goal::Module,
            strict: false,
        },
        _ => panic!("unknown goal"),
    }
}

fn decode<const N: usize, T>(hex: &str) -> T
where
    T: Encoding + Copy,
{
    assert_eq!(hex.len(), N * 2);
    let mut bytes = [0; N];
    for (i, b) in bytes.iter_mut().enumerate() {
        *b = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap();
    }
    let record = T::decode(&bytes).unwrap();
    let mut output = [0; N];
    record.encode(&mut output).unwrap();
    assert_eq!(bytes, output);
    record
}

fn fixtures(corpus: &Corpus, mut visit: impl FnMut(&'static str, Fixture)) {
    let out = PathBuf::from(std::env::var_os("TEST_UNDECLARED_OUTPUTS_DIR").unwrap())
        .join(corpus.directory);
    std::fs::create_dir_all(&out).unwrap();
    let bodies: Vec<_> = corpus.bodies.lines().collect();
    let mut digests = corpus.digests.lines().filter(|row| !row.starts_with('#'));
    std::fs::write(out.join("SHA256SUMS"), corpus.digests).unwrap();
    let mut count = 0;
    let mut seen = vec![false; bodies.len()];
    let mut lines = corpus.headers.lines();
    let mut writers = BTreeSet::new();
    while let Some(writer) = lines.next() {
        let mut fields = writer.strip_prefix('#').unwrap().split('\t');
        let sha = fields.next().unwrap();
        assert!(writers.insert(sha));
        let (digest, filename) = digests.next().unwrap().split_once("  ").unwrap();
        assert_eq!(filename.strip_suffix(".tsv"), Some(sha));
        assert_eq!(digest.len(), 64);
        assert!(digest.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(sha.len(), 40);
        assert!(sha.bytes().all(|b| b.is_ascii_hexdigit()));
        let label = fields.next().unwrap();
        let version: u32 = label.trim_end_matches('L').parse().unwrap();
        let n: usize = fields.next().unwrap().parse().unwrap();
        assert_eq!(fields.next(), None);
        let mut names = BTreeSet::new();
        let mut rows = String::new();
        let mut trace = String::new();
        for _ in 0..n {
            let (prefix, index) = lines.next().unwrap().rsplit_once('\t').unwrap();
            let index: usize = index.parse().unwrap();
            let body = bodies[index];
            seen[index] = true;
            writeln!(rows, "{prefix}\t{body}").unwrap();
            let fixture = Fixture::decode(corpus, prefix, body);
            assert_eq!(version, fixture.header.version);
            let name = fixture.case.name;
            assert!(names.insert(name));
            writeln!(trace, "{name}\t{:?}", fixture.header).unwrap();
            for record in &fixture.records[2..] {
                writeln!(trace, "{name}\t{record:?}").unwrap();
            }
            visit(label, fixture);
            count += 1;
        }
        let mut hash = Sha256::new();
        hash.update(rows.as_bytes());
        assert_eq!(hash.finish(), digest, "writer {sha}");
        std::fs::write(out.join(format!("{sha}.tsv")), rows).unwrap();
        std::fs::write(out.join(format!("{sha}.trace")), trace).unwrap();
    }
    assert!(digests.next().is_none());
    assert!(seen.into_iter().all(|v| v));
    assert_eq!(writers.len(), 18);
    assert_eq!(count, corpus.count);
}

fn first(corpus: &Corpus, name: &str) -> Fixture {
    for line in corpus.headers.lines() {
        if !line.starts_with('#') && line.split('\t').nth(1) == Some(name) {
            let (prefix, index) = line.rsplit_once('\t').unwrap();
            let body = corpus.bodies.lines().nth(index.parse().unwrap()).unwrap();
            return Fixture::decode(corpus, prefix, body);
        }
    }
    panic!("missing fixture {name}")
}

/// These are the only changed instruction sites in the authentic typed
/// fixtures on the 13→15 edge. Check every operand that this projection
/// overwrites. All other records are compared with the direct import.
fn expected_scope_edits(name: &str, records: &mut [CacheRecord<'static>]) {
    let start = records
        .iter()
        .position(|row| matches!(row, CacheRecord::Instruction(_)))
        .unwrap();
    let code = &mut records[start..];
    let catch = match name {
        "assignment" => Some(18),
        "catch" if code.len() == 31 => Some(19),
        "catch" => {
            assert_eq!(code.len(), 32);
            Some(20)
        }
        _ => None,
    };
    if let Some(site) = catch {
        assert_eq!(
            code[site],
            CacheRecord::Instruction(Instruction::EnterScope)
        );
        code[site] = CacheRecord::Instruction(Instruction::EnterCatchScope);
    }
    let stores: &[(usize, u32)] = match name {
        "assignment" | "async" | "generator" => &[(3, 2)],
        "closure" => &[(4, 3)],
        "template" => &[(3, 2), (5, 3)],
        "top" => &[(2, 1)],
        _ => &[],
    };
    for (declaration, &(site, id)) in stores.iter().enumerate() {
        let old = ConstantId(u32::try_from(declaration).unwrap());
        let kind = Declaration::GlobalFunction;
        assert_eq!(
            code[declaration],
            CacheRecord::Instruction(Instruction::Declare { name: old, kind })
        );
        let CacheRecord::Instruction(Instruction::StoreName {
            name: binding,
            src,
            strict,
        }) = code[site]
        else {
            panic!("missing global function store");
        };
        assert_eq!(binding, ConstantId(id));
        assert_eq!(strict, name == "top");
        code[declaration] = CacheRecord::Instruction(Instruction::Declare {
            name: binding,
            kind,
        });
        code[site] =
            CacheRecord::Instruction(Instruction::StoreScriptFunction { name: binding, src });
    }
}

// An intermediate table is an unverified test input. Apply the real
// record upgrades for this edge and submit it to the current verifier.
fn advance(records: &mut [CacheRecord<'static>], step: CodeStep) {
    let (CacheRecord::Header(header), body) = records.split_first_mut().unwrap() else {
        panic!("header required");
    };
    assert_eq!(header.version, step.from());
    for record in body {
        match record {
            CacheRecord::Constant(c) => *c = c.upgrade(step).unwrap(),
            CacheRecord::Function(f) => *f = f.upgrade(step).unwrap(),
            CacheRecord::ModuleEntry(m) => *m = m.upgrade(step).unwrap(),
            CacheRecord::Instruction(i) => *i = i.upgrade(step).unwrap(),
            CacheRecord::Unit(_) | CacheRecord::Source(_) => {}
            _ => panic!("unexpected cache record"),
        }
    }
    header.version = step.to();
}

/// Every genuine writer reaches current execution through direct import
/// and every adjacent upgrade. The same effects follow fresh compilation.
#[test]
fn all_origins_and_edges() {
    let mut samples = Vec::new();
    let mut controls = BTreeMap::new();
    let mut names = BTreeSet::new();
    let mut import_writers = Vec::new();
    fixtures(&PROGRAMS, |writer, fixture| {
        let case = fixture.case;
        if case.name == "import" {
            import_writers.push(writer);
            fixture.check_import_phases();
        }
        if names.insert(case.name) {
            let policy = Policy::default();
            let source = case.source.to_owned();
            let fresh = run(compile(&Local, &source, case.options, &policy)).unwrap();
            drop(source);
            case.execute(&fresh, &policy);
        }
        if case.name == "control" {
            let old = controls.insert(fixture.header.version, fixture.records.clone());
            if let Some(old) = old {
                assert_eq!(old, fixture.records);
            }
        }
        samples.push((writer, fixture));
    });
    assert_eq!(import_writers, ["12", "13", "13L"]);
    assert_eq!(names.len(), PROGRAMS.cases.lines().count());
    assert_eq!(
        controls.keys().copied().collect::<Vec<_>>(),
        (4..=13).collect::<Vec<_>>()
    );
    let mut replays = Replays::new();
    for (writer, fixture) in &samples {
        replays.visit(writer, fixture, &[Policy::default()], |step, staged| {
            if fixture.case.name == "control" && step.to() <= 13 {
                assert_eq!(staged, controls[&step.to()].as_slice());
            }
        });
    }
    replays.finish(&PROGRAMS);
}

/// Partial descriptors must fail before acknowledging a shard. Only a
/// completely absent descriptor requests an unpartitioned replay.
#[test]
fn shard_descriptors() {
    let fields = [
        Some(OsStr::new("8")),
        Some(OsStr::new("7")),
        Some(OsStr::new("status")),
    ];
    let parse = |[total, index, path]: [Option<&OsStr>; 3]| Shard::parse(total, index, path);
    assert_eq!(parse([None; 3]), Some(Shard { index: 0, total: 1 }));
    assert_eq!(parse(fields), Some(Shard { index: 7, total: 8 }));
    for slot in 0..fields.len() {
        let mut missing = fields;
        missing[slot] = None;
        assert_eq!(parse(missing), None);
        let mut alone = [None; 3];
        alone[slot] = fields[slot];
        assert_eq!(parse(alone), None);
        missing[slot] = Some(OsStr::new(""));
        assert_eq!(parse(missing), None);
    }
    for (slot, wrong) in [
        (0, "7"),
        (0, "08"),
        (1, "8"),
        (1, "07"),
        (1, "+1"),
        (1, "-1"),
    ] {
        let mut bad = fields;
        bad[slot] = Some(OsStr::new(wrong));
        assert_eq!(parse(bad), None);
    }
}

/// `RegExp` literals from before v11 must pay for validation that their
/// original verifier omitted, on top of every migration step.
#[test]
fn old_cost_cannot_grant_extra_work() {
    let f = first(&PROGRAMS, "regexp");
    let h = f.header;
    assert_eq!(h.version, 4);
    let steps = CodeUpgrade::cache(h.version).unwrap().steps().len();
    let count = 1
        + h.layout.instructions
        + h.layout.constants
        + h.sections.functions
        + h.sections.module_entries;
    // The final scope upgrade scans each instruction and has no names
    // to compare for this literal.
    let context = 6 * usize::try_from(h.layout.instructions).unwrap();
    let overhead = 1 + h.source_bytes + steps * usize::try_from(count).unwrap() + context;
    for mut policy in [Policy::default(), Policy::permissive()] {
        let current = f.load(&f.records, &policy).verify_work();
        assert!(current > f.work);
        let limit = overhead + current;
        for n in [overhead + f.work, limit - 1] {
            policy.set(Resource::VerifyWork, Limit::Finite(n));
            let result = run(import_cache(
                &Local,
                f.case.source,
                h.options,
                &policy,
                &mut Tape(f.records.iter()),
            ));
            assert!(matches!(
                result,
                Err(CacheError::Fault(Fault::Exhausted(Resource::VerifyWork)))
            ));
        }
        policy.set(Resource::VerifyWork, Limit::Finite(limit));
        let admitted = f.load(&f.records, &policy);
        f.case.execute(&admitted, &policy);
    }
}

/// A real dynamic import belongs to v12. Claiming an older origin must
/// fail at the first incompatible instruction, before the VM can run.
#[test]
fn forged_origin_is_rejected() {
    let f = first(&PROGRAMS, "import");
    assert_eq!(f.header.version, 12);
    for policy in [Policy::default(), Policy::permissive()] {
        let mut forged = f.records.clone();
        forged[0] = CacheRecord::Header(CacheHeader {
            version: 4,
            ..f.header
        });
        let result = run(import_cache(
            &Local,
            f.case.source,
            f.case.options,
            &policy,
            &mut Tape(forged.iter()),
        ));
        let step = CodeUpgrade::cache(4).unwrap().steps()[0];
        let expected = step.incompatible(CodeRecord::Instruction);
        assert!(matches!(result, Err(CacheError::Migration(error)) if error == expected));
        f.case.execute(&f.load(&f.records, &policy), &policy);
    }
}

/// Compare direct migration to every adjacent intermediate. At v7 only
/// the selector edits witnessed by the adjacent writers can differ.
#[test]
fn formal_parameters_across_all_writers() {
    let mut programs = BTreeMap::new();
    fixtures(&PARAMETERS, |label, fixture| {
        let writers = programs
            .entry(fixture.case.name)
            .or_insert_with(BTreeMap::new);
        assert!(writers.insert(label, fixture).is_none());
    });
    assert_eq!(programs.len(), PARAMETERS.cases.lines().count());
    let mut changed_cases = 0;
    let mut changed_selectors = 0;
    let mut changed_caches = 0;
    let mut replays = Replays::new();
    for (name, writers) in programs {
        assert_eq!(writers.contains_key("4"), name != "fields");
        assert_eq!(writers.len(), if name == "fields" { 17 } else { 18 });
        let old = &writers["6L"];
        let next = &writers["7"];
        let edits = old.parameter_edits(next);
        if !edits.is_empty() {
            changed_cases += 1;
            changed_selectors += edits.len();
        }
        let case = old.case;
        let fresh = run(compile(
            &Local,
            case.source,
            case.options,
            &Policy::default(),
        ))
        .unwrap();
        case.execute(&fresh, &Policy::default());
        for (writer, fixture) in &writers {
            if fixture.header.version <= 6 && !edits.is_empty() {
                changed_caches += 1;
            }
            replays.visit(
                writer,
                fixture,
                &[Policy::default(), Policy::permissive()],
                |step, staged| {
                    if step == CodeStep::StrictAssignments {
                        for &i in &edits {
                            assert_eq!(staged[i - 1..=i], old.records[i - 1..=i]);
                            staged[i] = next.records[i];
                        }
                        if fixture.header.version == 6 {
                            assert_eq!(staged, next.records.as_slice());
                        }
                    }
                },
            );
        }
    }
    assert_eq!(
        (changed_cases, changed_selectors, changed_caches),
        (16, 26, 79)
    );
    replays.finish(&PARAMETERS);
}

/// An obsolete strict binding cannot claim to be current. A broken
/// argument pair must fail at the historical step, before publication.
#[test]
fn incompatible_formals() {
    let f = first(&PARAMETERS, "arrow");
    assert_eq!(f.header.version, 4);
    let mut broken = f.records.clone();
    let record = broken
        .iter_mut()
        .find(|record| {
            matches!(
                record,
                CacheRecord::Instruction(Instruction::Argument { index: 0, .. })
            )
        })
        .unwrap();
    let CacheRecord::Instruction(Instruction::Argument { index, .. }) = record else {
        panic!("missing argument");
    };
    *index = 1;
    let mut forged = f.records.clone();
    forged[0] = CacheRecord::Header(CacheHeader {
        version: 7,
        ..f.header
    });
    let error = CodeStep::StrictAssignments.incompatible(CodeRecord::Instruction);
    for policy in [Policy::default(), Policy::permissive()] {
        let load = import_policy(&policy);
        let try_load = |records: &[CacheRecord<'static>]| {
            run(import_cache(
                &Local,
                f.case.source,
                f.case.options,
                &load,
                &mut Tape(records.iter()),
            ))
        };
        assert!(matches!(try_load(&broken), Err(CacheError::Migration(e)) if e == error));
        assert!(matches!(
            try_load(&forged),
            Err(CacheError::Fault(Fault::Bytecode(BytecodeError::Operand)))
        ));
        f.case.execute(&f.load(&f.records, &load), &policy);
    }
}

/// The authentic v13 assignment program needs both a bound catch and
/// a hoisted function. Require the whole cost and reject false roles.
#[test]
fn scope_recovery_cost_and_roles() {
    let image = first(&PROGRAMS, "assignment");
    assert_eq!(image.header.version, 13);
    assert_eq!(image.header.layout.instructions, 37);
    // The header, 19 constants, one function and 37 instructions cross
    // the edge. Compare one UTF-16 unit for the declaration named f.
    let required = 1 + image.header.source_bytes + 58 + image.work + 6 * 37 + 1;
    let start = image.records.len() - 37;
    let CacheRecord::Instruction(Instruction::StoreName {
        name,
        src,
        strict: false,
    }) = image.records[start + 3]
    else {
        panic!("missing global function")
    };
    for preset in [Policy::default(), Policy::permissive()] {
        for limit in [0, required - 1, required, required + 1] {
            let mut policy = preset.clone();
            policy.set(Resource::VerifyWork, Limit::Finite(limit));
            let result = run(import_cache(
                &Local,
                image.case.source,
                image.case.options,
                &policy,
                &mut Tape(image.records.iter()),
            ));
            if limit < required {
                assert!(matches!(
                    result,
                    Err(CacheError::Fault(Fault::Exhausted(Resource::VerifyWork)))
                ));
            } else {
                let code = result.unwrap();
                assert_eq!(code.verify_work(), image.work);
                image.case.execute(&code, &policy);
            }
        }
        for (site, op, kind) in [
            (
                3,
                Instruction::StoreName {
                    name,
                    src,
                    strict: true,
                },
                CodeRecord::Function,
            ),
            (
                3,
                Instruction::StoreScriptFunction { name, src },
                CodeRecord::Instruction,
            ),
            (18, Instruction::EnterCatchScope, CodeRecord::Instruction),
        ] {
            let mut forged = image.records.clone();
            forged[start + site] = CacheRecord::Instruction(op);
            let error = run(import_cache(
                &Local,
                image.case.source,
                image.case.options,
                &preset,
                &mut Tape(forged.iter()),
            ))
            .err()
            .unwrap();
            assert!(
                matches!(error, CacheError::Migration(cause) if cause == CodeStep::ScriptScopes.incompatible(kind)),
                "{error:?}"
            );
        }
        image
            .case
            .execute(&image.load(&image.records, &preset), &preset);
    }
}

/// An import from v12 can link a v4 module or receive a guest rejection.
/// Both idle encodings retain the queued request without transferring authority.
#[test]
fn migrated_import_requires_a_fresh_grant() {
    let entry = first(&PROGRAMS, "import");
    let module = first(&PROGRAMS, "module");
    assert_eq!((entry.header.version, module.header.version), (12, 4));
    for policy in [Policy::default(), Policy::permissive()] {
        for (reply, expected) in [
            (
                ModuleResolution::Module(ModuleKey(0)),
                "rejected === false && globalThis.result === 9",
            ),
            (
                ModuleResolution::Rejected(ErrorKind::Syntax),
                "rejected === true && !('result' in globalThis)",
            ),
        ] {
            let check = run(compile(
                &Local,
                expected,
                CompileOptions::default(),
                &policy,
            ))
            .unwrap();
            for historical in [false, true] {
                let program = |f: &Fixture| {
                    if historical {
                        f.load(&f.records, &import_policy(&policy))
                    } else {
                        run(compile(&Local, f.case.source, f.case.options, &policy)).unwrap()
                    }
                };
                let registry = [program(&module)];
                for encoding in [SnapshotEncoding::Fixed, SnapshotEncoding::Varint] {
                    ImportHost::new(true, reply).compare_restore(
                        &policy,
                        encoding,
                        program(&entry),
                        &registry,
                        &check,
                    );
                }
            }
        }
    }
}

/// Cached global declarations must respect each receiving realm's earlier
/// lexical bindings and restricted properties, even after re-export.
#[test]
fn migrated_declarations_use_the_receiving_global() {
    let policy = Policy::default();
    let load = import_policy(&policy);
    let script =
        |source: &str| run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let assigned = script(
        "o === globalThis.o && o.self === o &&
         !Object.getOwnPropertyDescriptor(globalThis, 'o').enumerable",
    );
    for (fixture, name, property_error) in [
        (first(&PARAMETERS, "top"), "add", Some(ErrorKind::Type)),
        (first(&PROGRAMS, "cycle"), "o", None),
    ] {
        assert_eq!(fixture.header.version, 4);
        let case = fixture.case;
        let fresh = run(compile(&Local, case.source, case.options, &policy)).unwrap();
        let migrated = fixture.load(&fixture.records, &load);
        let reused = run(import_cache(
            &Local,
            case.source,
            case.options,
            &load,
            &mut export_cache(&migrated),
        ))
        .unwrap();
        let lexical = script(&format!("let {name}=17;"));
        // Non-configurable, writable, non-enumerable data properties admit
        // a var initializer, but CanDeclareGlobalFunction rejects them.
        let property = script(&format!(
            "Object.defineProperty(globalThis, '{name}', {{value:17, writable:true}})"
        ));
        let unchanged = script(&format!("{name}===17"));
        for program in [&fresh, &migrated, &reused] {
            for (setup, expected) in [
                (&lexical, Some(ErrorKind::Syntax)),
                (&property, property_error),
            ] {
                let realm = Realm::new(&Local, &policy);
                run(realm.execute(setup)).unwrap();
                let result = run(realm.execute(program));
                if let Some(kind) = expected {
                    let Err(ExecutionError::Exception(value)) = result else {
                        panic!("expected global declaration rejection");
                    };
                    assert_eq!(realm.error_kind(value).unwrap(), Some(kind));
                    assert_eq!(
                        run(realm.execute(&unchanged)).unwrap(),
                        Value::Boolean(true)
                    );
                } else {
                    assert_eq!(result.unwrap(), Value::Boolean(true));
                    assert_eq!(run(realm.execute(&assigned)).unwrap(), Value::Boolean(true));
                }
            }
        }
    }
}
