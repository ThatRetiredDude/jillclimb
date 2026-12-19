//! External process protection for conformance test hosts on Linux.
#![forbid(unsafe_code)]

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::io::{self, Error, ErrorKind};
use std::process::Command;

const MIB: usize = 1 << 20;
const MAX_CHILD: usize = 3072 * MIB;

/// Every replacement child inherits the same verified process limits.
#[derive(Clone, Copy, Debug)]
pub struct WorkerLimits {
    bytes: usize,
}

impl WorkerLimits {
    pub fn new() -> io::Result<Self> {
        if !cfg!(target_os = "linux") {
            return Err(Error::new(ErrorKind::Unsupported, "Linux prlimit required"));
        }
        // Fault-injection tests may lower the cap, never raise it.
        let cap = match env::var("JILLCLIMB_WORKER_MEMORY_MIB") {
            Ok(value) => number(&value)?.checked_mul(MIB).ok_or_else(invalid)?,
            Err(env::VarError::NotPresent) => MAX_CHILD,
            Err(env::VarError::NotUnicode(_)) => return Err(invalid()),
        };
        let (inherited, _) = limits(
            &fs::read_to_string("/proc/self/limits")?,
            "Max address space",
        )?;
        let bytes = cap.min(MAX_CHILD).min(inherited);
        if bytes == 0 {
            return Err(Error::new(
                ErrorKind::OutOfMemory,
                "empty worker memory budget",
            ));
        }
        let candidate = Self { bytes };
        // Fail before submitting any inputs if the launcher is unavailable,
        // the OS refuses the limits or the sandbox hides process metadata.
        let probe = candidate
            .command("/usr/bin/cat")
            .arg("/proc/self/limits")
            .output()?;
        let actual = std::str::from_utf8(&probe.stdout).map_err(|_| invalid())?;
        if !probe.status.success()
            || limits(actual, "Max address space")? != (bytes, bytes)
            || limits(actual, "Max core file size")? != (0, 0)
        {
            return Err(Error::other("worker process limits were not enforced"));
        }
        Ok(candidate)
    }

    /// Hard virtual address space limit for each child, in bytes.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// Run a trusted worker in the same process as the launcher. This
    /// preserves pipes, the supervised PID and any coverage wrapper.
    pub fn command(&self, program: impl AsRef<OsStr>) -> Command {
        let mut command = Command::new("/usr/bin/prlimit");
        command
            .arg(format!("--as={0}:{0}", self.bytes))
            .args(["--core=0:0", "--"])
            .arg(program);
        command
    }
}

fn invalid() -> Error {
    Error::new(
        ErrorKind::InvalidData,
        "invalid worker memory configuration",
    )
}

fn number(text: &str) -> io::Result<usize> {
    text.parse().map_err(|_| invalid())
}

fn limits(text: &str, name: &str) -> io::Result<(usize, usize)> {
    let mut lines = text.lines().filter_map(|line| line.strip_prefix(name));
    let mut parts = lines.next().ok_or_else(invalid)?.split_whitespace();
    let mut next = || match parts.next() {
        Some("unlimited") => Ok(usize::MAX),
        Some(value) => number(value),
        None => Err(invalid()),
    };
    let soft = next()?;
    let hard = next()?;
    if soft > hard
        || parts.next() != Some("bytes")
        || parts.next().is_some()
        || lines.next().is_some()
    {
        return Err(invalid());
    }
    Ok((soft, hard))
}
