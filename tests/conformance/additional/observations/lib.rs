//! Supplemental profiles keep all IDs, expectations and verdicts in the test host.
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::ops::Range;
use std::path::PathBuf;
use std::time::SystemTime;

use jillclimb_subject::{Error, Fault, Observed};

pub use jillclimb_sha256::Sha256;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Every outcome carries the observation and any reason for withholding credit.
/// Host errors invalidate a run even when the case is a known failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Pass(String),
    Mismatch(String),
    Unsupported(String),
    Ambiguous(String),
    Quota(String),
    Timeout(String),
    Infrastructure(String),
}

impl Outcome {
    /// Compare an actual primitive with an independent expected value.
    /// An opaque object handle or symbol tag cannot establish identity.
    pub fn compare(actual: std::result::Result<Observed, Error>, expected: &Observed) -> Self {
        let actual = match actual {
            Ok(actual) => actual,
            Err(error) => return error.into(),
        };
        let detail = match &actual {
            Observed::Number(n) => format!("Number(0x{:016x})", n.to_bits()),
            Observed::String(units) => format!("String({})", text(units)),
            _ => format!("{actual:?}"),
        };
        let equal = match expected {
            Observed::Undefined => matches!(actual, Observed::Undefined),
            Observed::Null => matches!(actual, Observed::Null),
            Observed::Boolean(b) => matches!(&actual, Observed::Boolean(a) if a == b),
            Observed::Number(b) => matches!(actual, Observed::Number(a)
                if a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan())),
            Observed::String(b) => matches!(&actual, Observed::String(a) if a == b),
            Observed::BigInt { negative, words } => matches!(&actual,
                Observed::BigInt { negative: sign, words: limbs }
                if sign == negative && limbs == words),
            Observed::Object(_) | Observed::Symbol => return Self::Ambiguous(detail),
        };
        if equal {
            Self::Pass(detail)
        } else {
            Self::Mismatch(detail)
        }
    }

    /// Preserve partial output or other evidence when an operation failed.
    pub fn with_detail(mut self, detail: &str) -> Self {
        let (_, current) = self.parts();
        current.push('\n');
        current.push_str(detail);
        self
    }

    fn parts(&mut self) -> (&'static str, &mut String) {
        match self {
            Self::Pass(s) => ("pass", s),
            Self::Mismatch(s) => ("mismatch", s),
            Self::Unsupported(s) => ("unsupported", s),
            Self::Ambiguous(s) => ("ambiguous", s),
            Self::Quota(s) => ("quota", s),
            Self::Timeout(s) => ("timeout", s),
            Self::Infrastructure(s) => ("infrastructure", s),
        }
    }
}

impl From<Error> for Outcome {
    fn from(error: Error) -> Self {
        let detail = format!("{error:?}");
        match error {
            Error::Syntax(_) | Error::Link(_) | Error::Throw(_, _) | Error::Assertion => {
                Self::Mismatch(detail)
            }
            Error::Unsupported | Error::Denied(_) => Self::Unsupported(detail),
            Error::PendingModule
            | Error::ModuleRejection(_)
            | Error::UnhandledRejection
            | Error::ReadyJob => Self::Ambiguous(detail),
            Error::Fault(Fault::Overflow) => {
                Self::Unsupported(format!("{detail}: representation bound exceeded"))
            }
            Error::Quota(_) | Error::OutputLimit => Self::Quota(detail),
            Error::Timeout => Self::Timeout(detail),
            Error::Fault(_) | Error::Setup(_) => Self::Infrastructure(detail),
        }
    }
}

struct Report {
    file: BufWriter<File>,
    strict: bool,
    expected_failure: Vec<bool>,
    assigned: Range<usize>,
    next: usize,
    passes: usize,
    failures: usize,
    unexpected_passes: usize,
    unexpected_failures: usize,
    errors: usize,
    outcomes: BTreeMap<&'static str, usize>,
}

impl Report {
    fn start<T>(cases: &[(String, T)]) -> Result<Self> {
        let suite = env::var("SUITE")?;
        let count = number("CASE_COUNT")?;
        let digest = env::var("CASE_DIGEST")?;
        let strict = strict()?;
        let assigned = shard(count)?;
        if cases.len() != count {
            return Err(format!("inventory has {} cases, expected {count}", cases.len()).into());
        }
        let baseline = fs::read_to_string(env::var("BASELINE")?)?;
        let expected_failure = validate(cases, &digest, &baseline)?;
        let mut file = BufWriter::new(File::create_new(
            PathBuf::from(env::var("TEST_UNDECLARED_OUTPUTS_DIR")?).join("results.tsv"),
        )?);
        writeln!(file, "ordinal\tcase\tverdict\toutcome\tobservation")?;
        println!("{suite} count={count} digest={digest} ordinals={assigned:?} strict={strict}");
        Ok(Self {
            file,
            strict,
            expected_failure,
            next: assigned.start,
            assigned,
            passes: 0,
            failures: 0,
            unexpected_passes: 0,
            unexpected_failures: 0,
            errors: 0,
            outcomes: BTreeMap::new(),
        })
    }

    fn record(&mut self, id: &str, mut result: Outcome) -> Result<()> {
        let index = self.next;
        if !self.assigned.contains(&index) {
            return Err("extra result".into());
        }
        if result.parts().1.trim().is_empty() {
            result = Outcome::Infrastructure(format!("missing observation ({result:?})"));
        }
        let expected = self.expected_failure[index];
        let (verdict, count) = match &result {
            Outcome::Pass(_) if expected => ("XPASS", &mut self.unexpected_passes),
            Outcome::Pass(_) => ("PASS", &mut self.passes),
            Outcome::Infrastructure(_) => ("ERROR", &mut self.errors),
            Outcome::Mismatch(_)
            | Outcome::Unsupported(_)
            | Outcome::Ambiguous(_)
            | Outcome::Quota(_)
            | Outcome::Timeout(_) => {
                if expected {
                    ("XFAIL", &mut self.failures)
                } else {
                    ("FAIL", &mut self.unexpected_failures)
                }
            }
        };
        let (kind, detail) = result.parts();
        writeln!(self.file, "{index}\t{id}\t{verdict}\t{kind}\t{detail:?}")?;
        *count += 1;
        *self.outcomes.entry(kind).or_default() += 1;
        self.next += 1;
        Ok(())
    }

    fn finish(mut self) -> Result<()> {
        self.file.flush()?;
        println!(
            "PASS={} XPASS={} XFAIL={} FAIL={} ERROR={} outcomes={:?}",
            self.passes,
            self.unexpected_passes,
            self.failures,
            self.unexpected_failures,
            self.errors,
            self.outcomes,
        );
        if self.next != self.assigned.end || self.errors != 0 {
            return Err("missing or invalid observations".into());
        }
        if self.unexpected_passes != 0 || self.unexpected_failures != 0 {
            return Err("observations differ from known failures".into());
        }
        if self.strict && self.failures != 0 {
            return Err("known failures remain".into());
        }
        Ok(())
    }
}

/// Path to this profile's upstream data, as declared by Bazel.
pub fn upstream() -> Result<PathBuf> {
    let path = PathBuf::from(env::var("UPSTREAM")?);
    if !path.is_file() {
        return Err("missing upstream manifest".into());
    }
    Ok(path
        .parent()
        .ok_or("missing upstream source root")?
        .to_owned())
}

/// Preserve exact code units, including unpaired surrogates.
pub fn text(units: &[u16]) -> String {
    match String::from_utf16(units) {
        Ok(value) => format!("{value:?}"),
        Err(_) => format!("{units:?}"),
    }
}

/// Validate the entire inventory before evaluating even the first case.
pub fn run<T>(cases: Vec<(String, T)>, mut evaluate: impl FnMut(T) -> Outcome) -> Result<()> {
    let mut report = Report::start(&cases)?;
    let assigned = cases
        .into_iter()
        .skip(report.assigned.start)
        .take(report.assigned.len());
    for (id, input) in assigned {
        report.record(&id, evaluate(input))?;
    }
    report.finish()
}

/// Run bounded batches in order. No member of a batch with an incorrect
/// outcome count receives credit. Retain evidence and continue other batches.
pub fn run_batches<T>(
    cases: Vec<(String, T)>,
    batch_size: usize,
    mut evaluate: impl FnMut(&[T]) -> Vec<Outcome>,
) -> Result<()> {
    if batch_size == 0 {
        return Err("zero batch size".into());
    }
    let mut report = Report::start(&cases)?;
    let mut assigned = cases
        .into_iter()
        .skip(report.assigned.start)
        .take(report.assigned.len());
    while assigned.len() != 0 {
        let (ids, inputs): (Vec<_>, Vec<_>) = assigned.by_ref().take(batch_size).unzip();
        let outcomes = evaluate(&inputs);
        if outcomes.len() != ids.len() {
            let reason = format!(
                "batch {} had {} results for {} inputs",
                report.next,
                outcomes.len(),
                ids.len()
            );
            eprintln!("{reason}: {outcomes:?}");
            for id in ids {
                report.record(&id, Outcome::Infrastructure(reason.clone()))?;
            }
            continue;
        }
        for (id, result) in ids.into_iter().zip(outcomes) {
            report.record(&id, result)?;
        }
    }
    report.finish()
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id != "*"
        && !id.starts_with('!')
        && !id
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
}

fn validate<T>(cases: &[(String, T)], digest: &str, baseline: &str) -> Result<Vec<bool>> {
    if !baseline.is_empty() && !baseline.ends_with('\n') {
        return Err("unterminated baseline entry".into());
    }
    let default_failure = baseline.starts_with("*\n");
    let mut exceptions = BTreeSet::new();
    for line in baseline
        .split_terminator('\n')
        .skip(usize::from(default_failure))
    {
        let id = if default_failure {
            line.strip_prefix('!').ok_or("expected !id after *")?
        } else {
            line
        };
        if !valid_id(id) || !exceptions.insert(id) {
            return Err(format!("invalid or duplicate baseline entry {line:?}").into());
        }
    }
    let mut seen = BTreeSet::new();
    let mut hash = Sha256::new();
    let mut expected = Vec::with_capacity(cases.len());
    for (id, _) in cases {
        if !valid_id(id) || !seen.insert(id) {
            return Err(format!("invalid or duplicate case {id:?}").into());
        }
        hash.update(id.as_bytes());
        hash.update(b"\n");
        expected.push(default_failure != exceptions.remove(id.as_str()));
    }
    if let Some(id) = exceptions.first() {
        return Err(format!("unknown case in baseline {id:?}").into());
    }
    let actual = hash.finish();
    if actual != digest {
        return Err(format!("inventory digest {actual} differs from {digest}").into());
    }
    Ok(expected)
}

fn strict() -> Result<bool> {
    let target = match env::var("ADDITIONAL_STRICT")?.as_str() {
        "0" => false,
        "1" => true,
        _ => return Err("invalid supplemental strict mode".into()),
    };
    match env::var("JILLCLIMB_STRICT") {
        Err(env::VarError::NotPresent) => Ok(target),
        Ok(mode) if mode == "1" => Ok(true),
        Ok(_) | Err(env::VarError::NotUnicode(_)) => Err("invalid strict mode".into()),
    }
}

fn number(key: &str) -> Result<usize> {
    let s = env::var(key)?;
    let n: usize = s.parse()?;
    if n.to_string() != s {
        return Err(format!("invalid {key}").into());
    }
    Ok(n)
}

fn shard(count: usize) -> Result<Range<usize>> {
    let shards = number("CASE_SHARDS")?;
    if shards == 0 || shards > count {
        return Err("invalid profile shard count".into());
    }
    if shards == 1 {
        if env::var_os("TEST_TOTAL_SHARDS").is_some()
            || env::var_os("TEST_SHARD_INDEX").is_some()
            || env::var_os("TEST_SHARD_STATUS_FILE").is_some()
        {
            return Err("unexpected sharding".into());
        }
        return Ok(0..count);
    }
    let index = number("TEST_SHARD_INDEX")?;
    if index >= shards || number("TEST_TOTAL_SHARDS")? != shards {
        return Err("invalid Bazel shard configuration".into());
    }
    File::options()
        .append(true)
        .create(true)
        .open(env::var("TEST_SHARD_STATUS_FILE")?)?
        .set_modified(SystemTime::now())?;
    let width = count / shards;
    let longer = count % shards;
    let start = index * width + index.min(longer);
    Ok(start..start + width + usize::from(index < longer))
}
