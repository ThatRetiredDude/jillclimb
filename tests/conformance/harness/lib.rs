//! Ordered suite accounting. Only case verdicts are eligible for XFAIL.
#![forbid(unsafe_code)]

use std::collections::{BTreeSet, VecDeque};
use std::env;
use std::error::Error;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

const WORKERS: usize = 4;

pub type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub struct Suite {
    workers: Vec<Worker>,
    shard: Option<Shard>,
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
        Self::workers(1, None)
    }

    fn workers(count: usize, shard: Option<Shard>) -> Result<Self> {
        let baseline = Baseline::parse(&fs::read_to_string(env::var("BASELINE")?)?)?;
        let dir = env::var("TEST_UNDECLARED_OUTPUTS_DIR")?;
        let mut report = BufWriter::new(File::create(Path::new(&dir).join("results.tsv"))?);
        writeln!(report, "case\tverdict\tobservation")?;
        let mut workers = Vec::with_capacity(count);
        for lane in 0..count {
            let (first, stride) = match shard {
                Some(shard) => (1 + shard.index + shard.total * lane, shard.total * count),
                None => (1 + lane, count),
            };
            workers.push(Worker::start(first, stride)?);
        }
        Ok(Self {
            workers,
            shard,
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
        self.workers[0].send(mode, parts)?;
        self.receive(0, mode)
    }

    fn receive(&mut self, lane: usize, mode: &str) -> Result<String> {
        let reply = self.workers[lane].receive()?;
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
        let (verdict, count) = match (passed, self.expect(id)?) {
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

    // Every shard verifies the entire inventory, including the part of
    // the baseline consumed by its siblings. Only record emits verdicts.
    fn expect(&mut self, id: &str) -> Result<bool> {
        if !valid_id(id) || !self.seen.insert(id.to_owned()) {
            return Err(format!("invalid or duplicate case {id:?}").into());
        }
        Ok(self.baseline.expects_failure(id))
    }

    /// Require a clean shutdown, complete inventory and exact baseline match.
    pub fn finish(mut self) -> Result<()> {
        self.report.flush()?;
        for worker in self.workers {
            worker.finish()?;
        }
        if self.requested {
            return Err("unrecorded evaluation".into());
        }

        let name = env::var("SUITE")?;
        let count = self.seen.len();
        let digest = digest(&self.seen);
        let expected = env::var("CASE_COUNT")?.parse::<usize>()?;
        let recorded = self.passed + self.xfailed + self.xpassed + self.failed;
        let (scope, assigned) = if let Some(Shard { index, total }) = self.shard {
            let assigned = expected / total + usize::from(index < expected % total);
            let scope = format!(
                "shard {index}/{total}, inventory={count} ({digest}), assigned={assigned} recorded={recorded}"
            );
            (scope, assigned)
        } else {
            (format!("{count} cases ({digest}),"), expected)
        };
        println!(
            "{name}: {scope} PASS={} XFAIL={} XPASS={} FAIL={} unsupported={}",
            self.passed, self.xfailed, self.xpassed, self.failed, self.unsupported_count,
        );
        if count == 0 || count != expected || digest != env::var("CASE_DIGEST")? {
            return Err("case inventory differs from BUILD.bazel".into());
        }
        if assigned == 0 || recorded != assigned {
            return Err("incomplete report for assigned cases".into());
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

/// Each Test262 or Promises/A+ case expects a single request and an exact reply.
/// Keep one request outstanding per interpreter. Only the oldest may
/// enter the report, irrespective of when the other workers finish.
pub struct Ordered {
    suite: Suite,
    pending: VecDeque<Pending>,
    submitted: usize,
    unsupported_matches: Option<BufWriter<File>>,
    rejected: usize,
}

impl Ordered {
    pub fn start() -> Result<Self> {
        Self::workers(None)
    }

    /// Fail closed if Bazel omits or alters the fixed shard configuration.
    /// Every action audits all IDs. Global ordinals select the action and lane.
    pub fn sharded(total: u8) -> Result<Self> {
        Self::workers(Some(Shard::required(usize::from(total))?))
    }

    fn workers(shard: Option<Shard>) -> Result<Self> {
        let unsupported_matches = if shard.is_some() {
            let dir = env::var("TEST_UNDECLARED_OUTPUTS_DIR")?;
            let path = Path::new(&dir).join("unsupported_matches.tsv");
            let mut report = BufWriter::new(File::create(path)?);
            writeln!(report, "case\tobservation\tmissing")?;
            Some(report)
        } else {
            None
        };
        Ok(Self {
            suite: Suite::workers(WORKERS, shard)?,
            pending: VecDeque::new(),
            submitted: 0,
            unsupported_matches,
            rejected: 0,
        })
    }

    pub fn submit(
        &mut self,
        mode: &'static str,
        parts: &[&[u8]],
        id: String,
        expected: &str,
    ) -> Result<()> {
        self.submit_checked(mode, parts, id, expected, None)
    }

    /// Keep prerequisites and expectations in this host. Every assigned
    /// request reaches the interpreter without either field.
    pub fn submit_checked(
        &mut self,
        mode: &'static str,
        parts: &[&[u8]],
        id: String,
        expected: &str,
        missing: Option<&str>,
    ) -> Result<()> {
        if let Some(names) = missing
            && (!valid_id(names) || self.unsupported_matches.is_none())
        {
            return Err("invalid unsupported-match evidence".into());
        }
        let ordinal = self.submitted;
        self.submitted = ordinal.checked_add(1).ok_or("request ordinal overflow")?;
        if let Some(shard) = self.suite.shard
            && ordinal % shard.total != shard.index
        {
            self.suite.expect(&id)?;
            return Ok(());
        }
        let lane = if self.pending.len() == self.suite.workers.len() {
            self.record_first()?
        } else {
            self.pending.len()
        };
        self.suite.workers[lane].send(mode, parts)?;
        self.pending.push_back(Pending {
            lane,
            mode,
            id,
            expected: expected.to_owned(),
            missing: missing.map(str::to_owned),
        });
        Ok(())
    }

    fn record_first(&mut self) -> Result<usize> {
        let case = self.pending.pop_front().ok_or("no pending request")?;
        let result = self
            .suite
            .receive(case.lane, case.mode)
            .map_err(|error| format!("{}: {error}", case.id))?;
        let mut passed = result == case.expected;
        if passed
            && (result == "ok" || result.starts_with("throw "))
            && let Some(missing) = case.missing
        {
            // Retain both the raw runtime reply and its reason for zero
            // credit. Syntax and link errors precede runtime prerequisites.
            let report = self
                .unsupported_matches
                .as_mut()
                .ok_or("missing unsupported-match ledger")?;
            writeln!(report, "{}\t{result}\t{missing}", case.id)?;
            self.rejected += 1;
            self.suite.unsupported = true;
            passed = false;
        }
        self.suite.record(&case.id, passed, &result)?;
        Ok(case.lane)
    }

    pub fn finish(mut self) -> Result<()> {
        while !self.pending.is_empty() {
            self.record_first()?;
        }
        if let Some(mut report) = self.unsupported_matches {
            report.flush()?;
            println!("unsupported matches={}", self.rejected);
        }
        self.suite.finish()
    }
}

#[derive(Clone, Copy)]
struct Shard {
    index: usize,
    total: usize,
}

impl Shard {
    fn required(total: usize) -> Result<Self> {
        let declared = env::var("TEST_TOTAL_SHARDS")?;
        let label = env::var("TEST_SHARD_INDEX")?;
        let index: usize = label.parse()?;
        if declared != total.to_string() || index >= total || label != index.to_string() {
            return Err("invalid Bazel shard configuration".into());
        }
        // Bazel requires a status file to acknowledge sharding support.
        File::options()
            .create(true)
            .append(true)
            .open(env::var_os("TEST_SHARD_STATUS_FILE").ok_or("missing shard status path")?)?
            .set_modified(SystemTime::now())?;
        Ok(Self { index, total })
    }
}

struct Pending {
    lane: usize,
    mode: &'static str,
    id: String,
    expected: String,
    missing: Option<String>,
}

struct Worker {
    child: Child,
    input: Option<BufWriter<ChildStdin>>,
    output: BufReader<ChildStdout>,
}

impl Worker {
    fn start(first: usize, stride: usize) -> Result<Self> {
        let mut command = Command::new(env::current_dir()?.join(env::var("EMBEDDER")?));
        command.arg("--conformance");
        if stride > 1 {
            command.arg(first.to_string()).arg(stride.to_string());
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let input = BufWriter::new(child.stdin.take().ok_or("no stdin")?);
        let output = BufReader::new(child.stdout.take().ok_or("no stdout")?);
        Ok(Self {
            child,
            input: Some(input),
            output,
        })
    }

    fn send(&mut self, mode: &str, parts: &[&[u8]]) -> Result<()> {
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
        let input = self.input.as_mut().ok_or("closed request stream")?;
        input.write_all(&size.to_le_bytes())?;
        input.write_all(&frame)?;
        input.flush()?;
        Ok(())
    }

    fn receive(&mut self) -> Result<String> {
        let mut reply = String::new();
        self.output.by_ref().take(4096).read_line(&mut reply)?;
        if reply.pop() != Some('\n') || !valid_reply(&reply) {
            return Err(format!("invalid or missing response {reply:?}").into());
        }
        Ok(reply)
    }

    fn finish(mut self) -> Result<()> {
        drop(self.input.take());
        if !self.output.fill_buf()?.is_empty() {
            return Err("unexpected trailing response".into());
        }
        let status = self.child.wait()?;
        if !status.success() {
            return Err(format!("incomplete suite (interpreter {status})").into());
        }
        Ok(())
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        // A transport failure can abandon siblings waiting for input. Send
        // EOF without flushing a partial frame or blocking on a full pipe.
        if let Some(input) = self.input.take() {
            drop(input.into_parts());
        }
        // Allow cooperative children to finish writing their diagnostics.
        // Still kill and reap a child that ignores EOF or is blocked on output.
        let start = Instant::now();
        while let Ok(None) = self.child.try_wait() {
            if start.elapsed() >= Duration::from_millis(250) {
                let _ = self.child.kill();
                let _ = self.child.wait();
                break;
            }
            thread::sleep(Duration::from_millis(1));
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
