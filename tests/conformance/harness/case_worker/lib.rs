//! One framed conformance request at a time per interpreter process.
//! The caller retains all case identifiers, expectations and verdict rules.
#![forbid(unsafe_code)]

use std::env;
use std::error::Error;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use jillclimb_request_limits::{MAX_BYTES, ordinal};
use jillclimb_worker_limits::WorkerLimits;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub struct Worker {
    limits: WorkerLimits,
    first: u64,
    stride: u64,
    completed: u64,
    timeout: Duration,
    deadline: Option<Instant>,
    process: Option<Process>,
}

impl Worker {
    /// The supervisor can stop a stuck worker even when the guest runs
    /// without a timer.
    pub const TIMEOUT: Duration =
        jillclimb_request_limits::TIMEOUT.saturating_add(Duration::from_secs(60));

    pub fn start(
        first: usize,
        stride: usize,
        timeout: Duration,
        limits: WorkerLimits,
    ) -> Result<Self> {
        let first = u64::try_from(first)?;
        let stride = u64::try_from(stride)?;
        ordinal(first, stride, 0).ok_or("invalid request lane")?;
        Ok(Self {
            limits,
            first,
            stride,
            completed: 0,
            timeout,
            deadline: None,
            process: Some(Process::start(first, stride, 0, limits)?),
        })
    }

    pub fn send(&mut self, mode: &str, parts: &[&[u8]]) -> Result<()> {
        if self.deadline.is_some() {
            return Err("request already pending".into());
        }
        let request = ordinal(self.first, self.stride, self.completed).ok_or("invalid ordinal")?;
        let mut frame = vec![0; 4];
        write!(frame, "{mode}")?;
        for part in parts {
            write!(frame, " {}", part.len())?;
        }
        writeln!(frame)?;
        let mut size = frame.len() - 4;
        for part in parts {
            size = size.checked_add(part.len()).ok_or("oversized request")?;
        }
        if size > MAX_BYTES {
            return Err("oversized request".into());
        }
        frame[..4].copy_from_slice(&u32::try_from(size)?.to_le_bytes());
        for part in parts {
            frame.extend_from_slice(part);
        }
        if self.process.is_none() {
            // Never replay an interrupted request or transfer interpreter
            // state from the previous process to its successor.
            self.process = Some(Process::start(
                self.first,
                self.stride,
                self.completed,
                self.limits,
            )?);
        }
        let child = self.process.as_ref().ok_or("missing process")?;
        let commands = child.commands.as_ref().ok_or("closed request stream")?;
        let input = commands.input.try_recv()?;
        self.deadline = Some(
            Instant::now()
                .checked_add(self.timeout)
                .ok_or("invalid timeout")?,
        );
        commands.send.send((input, frame, request))?;
        Ok(())
    }

    pub fn receive(&mut self) -> Result<String> {
        let deadline = self.deadline.take().ok_or("no pending request")?;
        let child = self.process.as_ref().ok_or("missing process")?;
        let request = ordinal(self.first, self.stride, self.completed).ok_or("invalid ordinal")?;
        self.completed = self.completed.checked_add(1).ok_or("ordinal overflow")?;
        // A sibling may already have replied while the ordered harness was
        // waiting on an older request. Judge delivery by the pipe reader's time.
        let observed = match child
            .replies
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            Ok((time, Ok(Response::Line(line)))) if time < deadline => {
                let reply = validate(line)?;
                if matches!(reply.as_str(), "timeout" | "host-resource") {
                    self.retire()?;
                }
                return Ok(reply);
            }
            Ok(observed) => Some(observed),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => return Err("lost interpreter pipe".into()),
        };
        let mut child = self.process.take().ok_or("missing process")?;
        let already_exited = child.child.try_wait()?.is_some();
        let shutting_down = Instant::now();
        let exit = child.close(Duration::from_secs(1))?;
        let (time, response) = match observed {
            Some(observed) => observed,
            None => child.replies.try_recv()?,
        };
        let detail = match response? {
            Response::Line(line) => {
                let reply = validate(line)?;
                if time < deadline {
                    exit.require_clean()?;
                    return Ok(reply);
                }
                format!(" after {reply}")
            }
            Response::End { acknowledged } => {
                if acknowledged && let Exit::Crash(status) = exit {
                    // The child accepted this ordinal but never published a
                    // reply. A signal alone cannot identify an OS memory kill.
                    let message = format!("request {request}: process crash ({status})\n");
                    io::stderr().lock().write_all(message.as_bytes())?;
                    return Ok("crash".to_owned());
                }
                if already_exited || time < shutting_down || time < deadline {
                    return Err("invalid or missing response".into());
                }
                // Closing stdin may release a stalled read. Killing a peer
                // that never reads may interrupt the write before it can ack.
                String::new()
            }
        };
        let state = match exit {
            Exit::Closed => "closed",
            Exit::Killed => "killed",
            Exit::Crash(status) => return Err(format!("unassociated crash ({status})").into()),
        };
        let message = format!("request {request}: process watchdog timeout ({state}){detail}\n");
        io::stderr().lock().write_all(message.as_bytes())?;
        Ok("timeout".to_owned())
    }

    pub fn finish(mut self) -> Result<()> {
        if self.deadline.is_some() {
            return Err("unrecorded request".into());
        }
        self.retire()
    }

    fn retire(&mut self) -> Result<()> {
        if let Some(mut child) = self.process.take() {
            child.close(Duration::from_secs(30))?.require_clean()?;
        }
        Ok(())
    }
}

struct Commands {
    send: Sender<(ChildStdin, Vec<u8>, u64)>,
    input: Receiver<ChildStdin>,
}

struct Process {
    child: Child,
    commands: Option<Commands>,
    replies: Receiver<(Instant, io::Result<Response>)>,
    pipes: Option<JoinHandle<io::Result<()>>>,
}

impl Process {
    fn start(first: u64, stride: u64, completed: u64, limits: WorkerLimits) -> Result<Self> {
        // Use the declared executable on every launch, including when a
        // coverage launcher registers each interpreter child independently.
        let mut command = limits.command(env::current_dir()?.join(env::var("EMBEDDER")?));
        command.arg("--conformance-worker");
        if stride > 1 || completed != 0 {
            command.arg(first.to_string()).arg(stride.to_string());
            if completed != 0 {
                command.arg(completed.to_string());
            }
        }
        let (send, requests) = mpsc::channel();
        let (open, input) = mpsc::channel();
        let (observed, replies) = mpsc::channel();
        let mut process = Self {
            child: command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()?,
            commands: Some(Commands { send, input }),
            replies,
            pipes: None,
        };
        open.send(process.child.stdin.take().ok_or("no stdin")?)?;
        let mut output = BufReader::new(process.child.stdout.take().ok_or("no stdout")?);
        // One persistent I/O thread covers blocked writes as well as reads.
        // Return ownership of stdin before reading so close can signal EOF
        // even if the interpreter has not produced its reply.
        process.pipes = Some(thread::Builder::new().spawn(move || {
            for (mut input, bytes, request) in requests {
                let sent = input.write_all(&bytes);
                drop(bytes);
                let _ = open.send(input);
                let reply = Response::read(&mut output, request, sent);
                if observed.send((Instant::now(), reply)).is_err() {
                    break;
                }
            }
            if !output.fill_buf()?.is_empty() {
                return Err(io::Error::other("unexpected trailing response"));
            }
            Ok(())
        })?);
        Ok(process)
    }

    /// Shut down both sides of the stream and reap the peer. Only intentional
    /// termination by the watchdog may count as a request timeout.
    fn close(&mut self, grace: Duration) -> Result<Exit> {
        drop(self.commands.take());
        let start = Instant::now();
        let mut killed = false;
        let status = loop {
            if let Some(status) = self.child.try_wait()? {
                break status;
            }
            if start.elapsed() >= grace {
                self.child.kill()?;
                killed = true;
                break self.child.wait()?;
            }
            thread::sleep(Duration::from_millis(1));
        };
        if let Some(pipes) = self.pipes.take() {
            pipes
                .join()
                .map_err(|_| "interpreter pipe thread failed")??;
        }
        // An independent crash can race the kill request. A Unix peer
        // terminated by Child::kill must report SIGKILL.
        #[cfg(unix)]
        let killed = killed && std::os::unix::process::ExitStatusExt::signal(&status) == Some(9);
        if killed {
            Ok(Exit::Killed)
        } else if status.success() {
            Ok(Exit::Closed)
        } else if matches!(status.code(), None | Some(101)) {
            // A fatal signal or Rust panic can interrupt a valid request.
            // Protocol, startup and launcher errors still invalidate the run.
            Ok(Exit::Crash(status))
        } else {
            Err(format!("incomplete suite (interpreter {status})").into())
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // Infrastructure errors abandon pending siblings. Bound their cleanup
        // even if a pipe is full or a child ignores EOF.
        if self.commands.is_some() || self.pipes.is_some() {
            let _ = self.close(Duration::from_millis(250));
        }
    }
}

enum Exit {
    Closed,
    Killed,
    Crash(ExitStatus),
}

impl Exit {
    fn require_clean(&self) -> Result<()> {
        match self {
            Self::Closed => Ok(()),
            Self::Killed => Err("incomplete suite (interpreter did not exit)".into()),
            Self::Crash(status) => Err(format!("unassociated crash ({status})").into()),
        }
    }
}

enum Response {
    Line(String),
    End { acknowledged: bool },
}

impl Response {
    fn read(output: &mut impl BufRead, request: u64, sent: io::Result<()>) -> io::Result<Self> {
        // A worker can die after reading the header while the parent is
        // still writing a large payload. Retain its receipt even on EPIPE.
        let interrupted = match sent {
            Ok(()) => None,
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Some(error),
            Err(error) => return Err(error),
        };
        if output.fill_buf()?.is_empty() {
            return Ok(Self::End {
                acknowledged: false,
            });
        }
        let mut receipt = [0; 8];
        output.read_exact(&mut receipt)?;
        if receipt != request.to_le_bytes() {
            return Err(io::Error::other("incorrect request receipt"));
        }
        let mut line = String::new();
        if output.take(4096).read_line(&mut line)? == 0 {
            return Ok(Self::End { acknowledged: true });
        }
        if let Some(error) = interrupted {
            return Err(error);
        }
        Ok(Self::Line(line))
    }
}

fn validate(mut reply: String) -> Result<String> {
    if reply.pop() != Some('\n') || !valid_reply(&reply) {
        return Err(format!("invalid or missing response {reply:?}").into());
    }
    Ok(reply)
}

pub fn valid_reply(reply: &str) -> bool {
    if matches!(
        reply,
        "hello world"
            | "ok"
            | "unsupported"
            | "failure"
            | "timeout"
            | "host-resource"
            | "verified throw Test262Error"
            | "verified single unhandled rejection"
            | "verified multiple unhandled rejections"
    ) {
        return true;
    }
    let Some((tag, value)) = reply.split_once(' ') else {
        return false;
    };
    matches!(tag, "ok" | "parse" | "resolution" | "throw")
        && !value.is_empty()
        && value.bytes().all(|byte| byte.is_ascii_graphic())
}
