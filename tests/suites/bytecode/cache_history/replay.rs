//! Replay typed cache records from unchanged historical compilers.
//! See `SHA256SUMS` for the original producers and the JC1 fixture format.
//! The replay does not use the compiler to reconstruct historical inputs.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::fmt::Write;
use std::path::PathBuf;
use std::slice::Iter;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::bytecode::{
    BYTECODE_VERSION, CodeRecord, CodeStep, CodeUpgrade, Layout, Sections,
};
use jillclimb_interpreter::{
    CacheError, CacheHeader, CacheReader, CacheRecord, Capability, CompileOptions, ExecutionError,
    Fault, Goal, HostBinding, Limit, Policy, Program, Realm, Resource, Value, compile,
    export_cache, import_cache,
};
use jillclimb_records::{
    CONSTANT_BYTES, Encoding, FUNCTION_BYTES, INSTRUCTION_BYTES, MODULE_ENTRY_BYTES,
};

const HEADERS: &str = include_str!("headers.tsv");
const BODIES: &str = include_str!("bodies.tsv");
const DIGESTS: &str = include_str!("SHA256SUMS");
const CASES: &str = include_str!("cases.tsv");

#[derive(Clone, Copy)]
struct Case {
    name: &'static str,
    source: &'static str,
    options: CompileOptions,
    follow: Option<&'static str>,
}

impl Case {
    fn find(name: &str) -> Self {
        for line in CASES.lines() {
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

    fn execute(&self, code: &Program<Vec<u8>>, policy: &Policy) {
        let realm = Realm::new(&Local, policy);
        let first = run(realm.execute(code));
        if self.name == "import" {
            // An embedder must grant module loading independently of any cache.
            assert!(matches!(
                first,
                Err(ExecutionError::Fault(Fault::MissingCapability(
                    Capability::ModuleLoader
                )))
            ));
            return;
        }
        let expected = if self.options.goal == Goal::Module {
            Value::Undefined
        } else {
            Value::Boolean(true)
        };
        assert_eq!(first.unwrap(), expected, "{}", self.name);
        if self.name == "host" {
            let granted = Realm::new(&Local, policy);
            run(granted.install(None, "external", HostBinding::Object)).unwrap();
            assert_eq!(run(granted.execute(code)).unwrap(), Value::Boolean(false));
            assert_eq!(run(realm.execute(code)).unwrap(), Value::Boolean(true));
        }
        if matches!(self.name, "async" | "promise") {
            assert!(run(realm.run_next_job()).unwrap());
        }
        assert!(!run(realm.run_next_job()).unwrap());
        if let Some(source) = self.follow {
            let check = run(compile(&Local, source, CompileOptions::default(), policy)).unwrap();
            assert_eq!(
                run(realm.execute(&check)).unwrap(),
                Value::Boolean(true),
                "{}",
                self.name
            );
        }
    }
}

struct Fixture {
    case: Case,
    work: usize,
    bytes: usize,
    header: CacheHeader,
    records: Vec<CacheRecord<'static>>,
}

impl Fixture {
    fn decode(prefix: &str, suffix: &'static str) -> Self {
        let mut f = prefix.split('\t');
        assert_eq!(f.next(), Some("JC1"));
        let case = Case::find(f.next().unwrap());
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

    fn replay(&self, controls: &BTreeMap<u32, Vec<CacheRecord<'static>>>) {
        let plan = CodeUpgrade::cache(self.header.version).unwrap();
        let case = self.case;
        let policy = Policy::default();
        let mut import = policy.clone();
        import.set(Resource::ParseWork, Limit::Finite(0));
        import.set(Resource::CompileWork, Limit::Finite(0));
        let code = self.load(&self.records, &import);
        assert_eq!(code.byte_len(), self.bytes);
        case.execute(&code, &policy);
        let trusted = Policy::permissive();
        let reused = run(import_cache(
            &Local,
            case.source,
            case.options,
            &trusted,
            &mut export_cache(&code),
        ))
        .unwrap();
        case.execute(&reused, &trusted);
        let mut staged = self.records.clone();
        for &step in plan.steps() {
            advance(&mut staged, step);
            if case.name == "control" && step.to() <= 13 {
                assert_eq!(&staged, &controls[&step.to()]);
            }
            let next = self.load(&staged, &import);
            let mut expected = export_cache(&code);
            let mut actual = export_cache(&next);
            while let Some(row) = expected.next_record().unwrap() {
                assert_eq!(Some(row), actual.next_record().unwrap());
            }
            assert_eq!(actual.next_record().unwrap(), None);
            case.execute(&next, &policy);
        }
        let mut exported = export_cache(&reused);
        for row in &staged {
            assert_eq!(exported.next_record().unwrap(), Some(*row));
        }
        assert_eq!(exported.next_record().unwrap(), None);
        assert!(matches!(staged[0], CacheRecord::Header(h) if h.version == BYTECODE_VERSION));
    }
}

struct Tape<'a>(Iter<'a, CacheRecord<'static>>);

impl CacheReader for Tape<'_> {
    type Error = Infallible;

    fn next_record(&mut self) -> Result<Option<CacheRecord<'_>>, Infallible> {
        Ok(self.0.next().copied())
    }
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

fn fixtures(mut visit: impl FnMut(Fixture)) {
    let out = PathBuf::from(std::env::var_os("TEST_UNDECLARED_OUTPUTS_DIR").unwrap());
    let bodies: Vec<_> = BODIES.lines().collect();
    let mut digests = DIGESTS.lines().filter(|row| !row.starts_with('#'));
    std::fs::write(out.join("SHA256SUMS"), DIGESTS).unwrap();
    let mut count = 0;
    let mut seen = vec![false; bodies.len()];
    let mut lines = HEADERS.lines();
    while let Some(writer) = lines.next() {
        let mut fields = writer.strip_prefix('#').unwrap().split('\t');
        let sha = fields.next().unwrap();
        let (digest, filename) = digests.next().unwrap().split_once("  ").unwrap();
        assert_eq!(filename.strip_suffix(".tsv"), Some(sha));
        assert_eq!(digest.len(), 64);
        assert!(digest.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(sha.len(), 40);
        assert!(sha.bytes().all(|b| b.is_ascii_hexdigit()));
        let label = fields.next().unwrap();
        let version: u32 = label.trim_end_matches('L').parse().unwrap();
        let n: usize = fields.next().unwrap().parse().unwrap();
        let mut rows = String::new();
        let mut trace = String::new();
        for _ in 0..n {
            let (prefix, index) = lines.next().unwrap().rsplit_once('\t').unwrap();
            let index: usize = index.parse().unwrap();
            let body = bodies[index];
            seen[index] = true;
            writeln!(rows, "{prefix}\t{body}").unwrap();
            let fixture = Fixture::decode(prefix, body);
            assert_eq!(version, fixture.header.version);
            let name = fixture.case.name;
            writeln!(trace, "{name}\t{:?}", fixture.header).unwrap();
            for record in &fixture.records[2..] {
                writeln!(trace, "{name}\t{record:?}").unwrap();
            }
            visit(fixture);
            count += 1;
        }
        std::fs::write(out.join(format!("{sha}.tsv")), rows).unwrap();
        std::fs::write(out.join(format!("{sha}.trace")), trace).unwrap();
    }
    assert!(digests.next().is_none());
    assert!(seen.into_iter().all(|v| v));
    assert_eq!(count, 380);
}
fn first(name: &str) -> Fixture {
    for line in HEADERS.lines() {
        if !line.starts_with('#') && line.split('\t').nth(1) == Some(name) {
            let (prefix, index) = line.rsplit_once('\t').unwrap();
            return Fixture::decode(prefix, BODIES.lines().nth(index.parse().unwrap()).unwrap());
        }
    }
    panic!("missing fixture {name}")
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
    fixtures(|fixture| {
        let case = fixture.case;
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
        samples.push(fixture);
    });
    assert_eq!(names.len(), CASES.lines().count());
    assert_eq!(
        controls.keys().copied().collect::<Vec<_>>(),
        (4..=13).collect::<Vec<_>>()
    );
    for fixture in &samples {
        fixture.replay(&controls);
    }
}
/// `RegExp` literals from before v11 must pay for validation that their
/// original verifier omitted, on top of every migration step.
#[test]
fn old_cost_cannot_grant_extra_work() {
    let f = first("regexp");
    let h = f.header;
    assert_eq!(h.version, 4);
    let steps = CodeUpgrade::cache(h.version).unwrap().steps().len();
    let count = 1
        + h.layout.instructions
        + h.layout.constants
        + h.sections.functions
        + h.sections.module_entries;
    let overhead = 1 + h.source_bytes + steps * usize::try_from(count).unwrap();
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
    let f = first("import");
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
