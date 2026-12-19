//! Isolate supplemental observations from the process that publishes verdicts.
//!
//! A private duplex stream on child stdin keeps all protocol traffic separate
//! from libtest output. Each request authorizes just one consecutive group.
//! An interrupted group is never sent again.
#![forbid(unsafe_code)]

use std::env;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, ErrorKind, Read, Write};
use std::net::Shutdown;
use std::ops::Range;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use jillclimb_request_limits::{MAX_BYTES, TIMEOUT};
use jillclimb_worker_limits::WorkerLimits;

const FIRST: &str = "JILLCLIMB_PROFILE_FIRST";
const READY: [u8; 8] = *b"PROFILE1";
const COMPLETE: [u8; 8] = *b"COMPLETE";

/// One external worker per Bazel shard. Verify every reply before publishing
/// the group. The next request after an interruption starts a fresh process.
pub struct Supervisor {
    limits: WorkerLimits,
    timeout: Duration,
    process: Option<Process>,
}

impl Supervisor {
    pub const TIMEOUT: Duration = TIMEOUT.saturating_add(Duration::from_secs(60));

    pub fn new(timeout: Duration) -> io::Result<Self> {
        let limits = WorkerLimits::new()?;
        Ok(Self {
            limits,
            timeout,
            process: None,
        })
    }

    /// Accept partial replies as evidence. They cannot earn credit if the
    /// group fails, including after a hard timeout or an abnormal final exit.
    /// Return true from `accept` to retire the worker after this group.
    pub fn request(
        &mut self,
        first: usize,
        ids: &[String],
        last: bool,
        mut accept: impl FnMut(&str, String) -> io::Result<bool>,
    ) -> Result<(), Failure> {
        let mut process = match self.process.take() {
            Some(process) => process,
            None => Process::start(self.limits, first, self.timeout).map_err(Failure::Setup)?,
        };
        let mut retire = last;
        let exchange = (|| {
            process.channel.get_mut().renew(self.timeout)?;
            let request = header(first, ids.len());
            let channel = process.channel.get_mut();
            channel
                .stream
                .set_write_timeout(Some(channel.remaining()?))?;
            channel.stream.write_all(&request)?;
            expect(&mut process.channel, request)?;
            let mut available = MAX_BYTES;
            for id in ids {
                let key = read_text(&mut process.channel, &mut available)?;
                if &key != id {
                    return Err(invalid("wrong supplemental case ID"));
                }
                let kind = read_text(&mut process.channel, &mut available)?;
                let detail = read_text(&mut process.channel, &mut available)?;
                retire |= accept(&kind, detail)?;
            }
            expect(&mut process.channel, COMPLETE)?;
            if !process.channel.buffer().is_empty() {
                return Err(invalid("unsolicited worker bytes"));
            }
            process.channel.get_ref().remaining()?;
            if retire {
                // The unfiltered worker still runs all post-observation
                // controls before closing the process descriptor.
                if process.channel.read(&mut [0])? != 0 {
                    return Err(invalid("trailing worker bytes"));
                }
                let status = process.wait()?;
                if !status.success() {
                    return Err(io::Error::other(format!("final worker exit {status}")));
                }
            }
            Ok(())
        })();
        match exchange {
            Ok(()) => {
                if !retire {
                    self.process = Some(process);
                }
                Ok(())
            }
            Err(error) => {
                let already_failed = process
                    .child
                    .try_wait()
                    .map_err(Failure::Setup)?
                    .is_some_and(|status| !status.success());
                let status = process.stop().map_err(Failure::Setup)?;
                if !already_failed
                    && matches!(error.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock)
                {
                    Err(Failure::Timeout(status))
                } else {
                    Err(Failure::Interrupted { status, error })
                }
            }
        }
    }
}

#[derive(Debug)]
pub enum Failure {
    /// The remaining shard cannot safely run without a working supervisor.
    Setup(io::Error),
    Timeout(ExitStatus),
    Interrupted {
        status: ExitStatus,
        error: io::Error,
    },
}

struct Process {
    child: Child,
    channel: BufReader<Window>,
}

impl Process {
    fn start(limits: WorkerLimits, first: usize, timeout: Duration) -> io::Result<Self> {
        let key = env::var("JILLCLIMB_TEST_PROGRAM").map_err(io::Error::other)?;
        let path = env::var_os(&key).ok_or_else(|| invalid("missing declared worker"))?;
        let program = env::current_dir()?.join(path);
        let (stream, input) = UnixStream::pair()?;
        let mut window = Window {
            stream,
            end: Instant::now(),
        };
        window.renew(timeout)?;
        let mut command = limits.command(&program);
        if key == "PROFILE_WORKER" {
            // Run the complete original test binary, including all controls.
            // Keep its output separate from the parent libtest summary.
            let root = env::var_os("TEST_UNDECLARED_OUTPUTS_DIR")
                .ok_or_else(|| invalid("missing worker log directory"))?;
            let log = File::create_new(PathBuf::from(root).join(format!("worker-{first}.log")))?;
            command
                .arg("--nocapture")
                .stderr(log.try_clone()?)
                .stdout(log);
        }
        let child = command
            .stdin(Stdio::from(OwnedFd::from(input)))
            .env(FIRST, first.to_string())
            .spawn()?;
        // Command retains its copy of child stdin for subsequent spawns.
        // Release it before reading READY so early worker exit delivers EOF.
        drop(command);
        let mut process = Self {
            child,
            channel: BufReader::new(window),
        };
        eprintln!(
            "supplemental worker pid={} first={first}",
            process.child.id()
        );
        let ready = expect(&mut process.channel, READY)
            .and_then(|()| process.channel.get_ref().remaining());
        if let Err(error) = ready {
            let status = process.stop()?;
            return Err(io::Error::new(
                error.kind(),
                format!("worker start {status}: {error}"),
            ));
        }
        Ok(process)
    }

    fn wait(&mut self) -> io::Result<ExitStatus> {
        loop {
            let remaining = self.channel.get_ref().remaining()?;
            if let Some(status) = self.child.try_wait()? {
                return Ok(status);
            }
            thread::sleep(remaining.min(Duration::from_millis(10)));
        }
    }

    fn stop(&mut self) -> io::Result<ExitStatus> {
        if let Some(status) = self.child.try_wait()? {
            return Ok(status);
        }
        // EOF can precede the OS exit notification. Preserve the real
        // status in that race without waiting indefinitely on a broken peer.
        let _ = self.channel.get_ref().stream.shutdown(Shutdown::Both);
        self.channel.get_mut().renew(Duration::from_secs(1))?;
        match self.wait() {
            Ok(status) => Ok(status),
            Err(error) if error.kind() == ErrorKind::TimedOut => {
                self.child.kill()?;
                self.child.wait()
            }
            Err(error) => Err(error),
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

struct Window {
    stream: UnixStream,
    end: Instant,
}

impl Window {
    fn renew(&mut self, timeout: Duration) -> io::Result<()> {
        self.end = Instant::now()
            .checked_add(timeout)
            .ok_or_else(|| invalid("invalid worker timeout"))?;
        Ok(())
    }

    fn remaining(&self) -> io::Result<Duration> {
        let left = self.end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            Err(ErrorKind::TimedOut.into())
        } else {
            Ok(left)
        }
    }
}

impl Read for Window {
    fn read(&mut self, data: &mut [u8]) -> io::Result<usize> {
        self.stream.set_read_timeout(Some(self.remaining()?))?;
        self.stream.read(data)
    }
}

/// Child endpoint. The child's full frozen inventory supplies its inputs.
pub struct Worker {
    first: usize,
    channel: BufWriter<UnixStream>,
}

impl Worker {
    pub fn active() -> bool {
        env::var_os(FIRST).is_some()
    }

    pub fn connect(assigned: Range<usize>) -> io::Result<Self> {
        let first = env::var(FIRST)
            .map_err(io::Error::other)?
            .parse::<usize>()
            .map_err(io::Error::other)?;
        if !assigned.contains(&first) {
            return Err(invalid("worker ordinal outside shard"));
        }
        let mut stream = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
        if !stream.peer_addr()?.is_unnamed() {
            return Err(invalid("expected private worker channel"));
        }
        stream.write_all(&READY)?;
        Ok(Self {
            first,
            channel: BufWriter::new(stream),
        })
    }

    pub const fn first(&self) -> usize {
        self.first
    }

    pub fn begin(&mut self, first: usize, count: usize) -> io::Result<()> {
        let request = header(first, count);
        expect(self.channel.get_mut(), request)?;
        self.channel.write_all(&request)?;
        self.channel.flush()
    }

    pub fn reply(&mut self, id: &str, kind: &str, detail: &str) -> io::Result<()> {
        for text in [id, kind, detail] {
            let size = u32::try_from(text.len()).map_err(io::Error::other)?;
            self.channel.write_all(&size.to_le_bytes())?;
            self.channel.write_all(text.as_bytes())?;
        }
        Ok(())
    }

    pub fn finish_group(&mut self) -> io::Result<()> {
        self.channel.write_all(&COMPLETE)?;
        self.channel.flush()
    }
}

fn header(first: usize, count: usize) -> [u8; 2 * size_of::<usize>()] {
    let mut fields = [0; 2 * size_of::<usize>()];
    let (ordinal, size) = fields.split_at_mut(size_of::<usize>());
    ordinal.copy_from_slice(&first.to_le_bytes());
    size.copy_from_slice(&count.to_le_bytes());
    fields
}

fn expect<const N: usize>(input: &mut impl Read, expected: [u8; N]) -> io::Result<()> {
    let mut raw = [0; N];
    input.read_exact(&mut raw)?;
    if raw != expected {
        return Err(invalid("invalid supplemental worker frame"));
    }
    Ok(())
}

fn read_text(input: &mut impl Read, available: &mut usize) -> io::Result<String> {
    let mut raw = [0; 4];
    input.read_exact(&mut raw)?;
    let size = usize::try_from(u32::from_le_bytes(raw)).map_err(io::Error::other)?;
    *available = available
        .checked_sub(size)
        .ok_or_else(|| invalid("oversized worker reply"))?;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(size).map_err(io::Error::other)?;
    bytes.resize(size, 0);
    input.read_exact(&mut bytes)?;
    String::from_utf8(bytes).map_err(|_| invalid("invalid UTF-8 worker reply"))
}

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, reason)
}
