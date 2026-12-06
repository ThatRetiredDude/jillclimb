//! One persistent embedding process per suite. Only case verdicts are eligible for XFAIL.
#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::env;
use std::error::Error;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

pub type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub struct Suite {
    child: Child,
    input: BufWriter<ChildStdin>,
    output: BufReader<ChildStdout>,
    report: BufWriter<File>,
    baseline: Baseline,
    seen: BTreeSet<String>,
    requested: bool,
    unsupported: bool,
    passed: usize,
    xfailed: usize,
    xpassed: usize,
    failed: usize,
    unsupported_count: usize,
}

impl Suite {
    /// Start the binary from the test's declared Bazel runfiles.
    pub fn start() -> Result<Self> {
        let baseline = Baseline::parse(&fs::read_to_string(env::var("BASELINE")?)?)?;
        let dir = env::var("TEST_UNDECLARED_OUTPUTS_DIR")?;
        let mut report = BufWriter::new(File::create(Path::new(&dir).join("results.tsv"))?);
        writeln!(report, "case\tverdict\tobservation")?;
        let mut child = Command::new(env::current_dir()?.join(env::var("EMBEDDER")?))
            .arg("--conformance")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let input = BufWriter::new(child.stdin.take().ok_or("no stdin")?);
        let output = BufReader::new(child.stdout.take().ok_or("no stdout")?);
        Ok(Self {
            child,
            input,
            output,
            report,
            baseline,
            seen: BTreeSet::new(),
            requested: false,
            unsupported: false,
            passed: 0,
            xfailed: 0,
            xpassed: 0,
            failed: 0,
            unsupported_count: 0,
        })
    }

    /// A payload begins with the mode and decimal part lengths separated by
    /// spaces, then LF and the concatenated bytes. Expectations stay in the grader.
    pub fn request(&mut self, mode: &str, parts: &[&[u8]]) -> Result<String> {
        let mut frame = Vec::new();
        write!(frame, "{mode}")?;
        for part in parts {
            write!(frame, " {}", part.len())?;
        }
        writeln!(frame)?;
        for part in parts {
            frame.extend_from_slice(part);
        }
        let size = u32::try_from(frame.len())?;
        self.input.write_all(&size.to_le_bytes())?;
        self.input.write_all(&frame)?;
        self.input.flush()?;
        let mut reply = String::new();
        self.output.by_ref().take(4096).read_line(&mut reply)?;
        if reply.pop() != Some('\n') || !valid_reply(&reply) {
            return Err(format!("invalid or missing response {reply:?}").into());
        }
        self.requested = true;
        // The plain greeting has no language semantics, including for negatives.
        self.unsupported |=
            reply == "unsupported" || (reply == "hello world" && mode != "greeting");
        Ok(reply)
    }

    /// Record one case, including all requests needed to judge it.
    pub fn record(&mut self, id: &str, passed: bool, observation: &str) -> Result<()> {
        if !self.requested || (self.unsupported && passed) {
            return Err(format!("missing or unsupported evaluation for {id}").into());
        }
        if !valid_id(id) || !self.seen.insert(id.to_owned()) {
            return Err(format!("invalid or duplicate case {id:?}").into());
        }
        let (verdict, count) = match (passed, self.baseline.expects_failure(id)) {
            (true, false) => ("PASS", &mut self.passed),
            (false, true) => ("XFAIL", &mut self.xfailed),
            (true, true) => ("XPASS", &mut self.xpassed),
            (false, false) => ("FAIL", &mut self.failed),
        };
        *count += 1;
        if matches!(verdict, "XPASS" | "FAIL") && *count <= 10 {
            println!("{verdict} {id} ({observation})");
        }
        self.unsupported_count += usize::from(self.unsupported);
        self.requested = false;
        self.unsupported = false;
        writeln!(self.report, "{id}\t{verdict}\t{observation}")?;
        Ok(())
    }

    /// Require a clean shutdown, complete inventory and exact baseline match.
    pub fn finish(mut self) -> Result<()> {
        drop(self.input);
        self.report.flush()?;
        if !self.output.fill_buf()?.is_empty() {
            return Err("unexpected trailing response".into());
        }
        let status = self.child.wait()?;
        if !status.success() || self.requested {
            return Err(format!("incomplete suite (interpreter {status})").into());
        }

        let name = env::var("SUITE")?;
        let count = self.seen.len();
        let digest = digest(&self.seen);
        println!(
            "{name}: {count} cases ({digest}), PASS={} XFAIL={} XPASS={} FAIL={} unsupported={}",
            self.passed, self.xfailed, self.xpassed, self.failed, self.unsupported_count,
        );
        if count == 0
            || count != env::var("CASE_COUNT")?.parse::<usize>()?
            || digest != env::var("CASE_DIGEST")?
        {
            return Err("case inventory differs from BUILD.bazel".into());
        }
        if let Some(stale) = self.baseline.exceptions.first() {
            return Err(format!("unknown case in baseline: {stale}").into());
        }
        if self.failed != 0 || self.xpassed != 0 {
            return Err("results differ from known_failures.bzl".into());
        }
        match env::var("JILLCLIMB_STRICT") {
            Err(env::VarError::NotPresent) => Ok(()),
            Ok(value) if value == "1" && self.xfailed == 0 => Ok(()),
            Ok(value) if value == "1" => Err("known failures remain".into()),
            _ => Err("unset JILLCLIMB_STRICT or set it to 1".into()),
        }
    }
}

struct Baseline {
    default_failure: bool,
    exceptions: BTreeSet<String>,
}

impl Baseline {
    fn parse(list: &str) -> Result<Self> {
        let mut lines = list.lines().peekable();
        let default_failure = lines.next_if_eq(&"*").is_some();
        let mut exceptions = BTreeSet::new();
        for entry in lines {
            let id = if default_failure {
                entry.strip_prefix('!').ok_or("expected !id after *")?
            } else {
                entry
            };
            if !valid_id(id) || !exceptions.insert(id.to_owned()) {
                return Err(format!("invalid or duplicate baseline entry {entry:?}").into());
            }
        }
        Ok(Self {
            default_failure,
            exceptions,
        })
    }

    fn expects_failure(&mut self, id: &str) -> bool {
        self.default_failure != self.exceptions.remove(id)
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id != "*" && !id.starts_with('!') && !id.chars().any(char::is_control)
}

fn valid_reply(reply: &str) -> bool {
    if matches!(reply, "hello world" | "ok" | "unsupported" | "failure") {
        return true;
    }
    let Some((tag, value)) = reply.split_once(' ') else {
        return false;
    };
    matches!(tag, "ok" | "parse" | "resolution" | "throw")
        && !value.is_empty()
        && value.bytes().all(|byte| byte.is_ascii_graphic())
}

// FNV-1a over sorted, LF-terminated IDs detects accidental inventory changes.
// Bazel separately verifies the SHA-256 of the upstream bytes.
fn digest(ids: &BTreeSet<String>) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for id in ids {
        for byte in id.bytes().chain(std::iter::once(b'\n')) {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    }
    format!("{hash:016x}")
}
