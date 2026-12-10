//! External process protection for conformance test hosts on Linux with cgroup v2.
#![forbid(unsafe_code)]

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::io::{self, Error, ErrorKind};
use std::path::{Component, Path};
use std::process::Command;

const MIB: usize = 1 << 20;
const GIB: usize = 1024 * MIB;
const MAX_CHILD: usize = 3 * GIB;
const CGROUP: &str = "/sys/fs/cgroup";

/// One reservation per test action. Start at most one process per lane and
/// reap it before restarting. The scheduler accounts for concurrent actions.
#[derive(Clone, Copy, Debug)]
pub struct Workers {
    count: usize,
    bytes: usize,
}

impl Workers {
    /// Use the scheduled child pool, or a single child's pool for standalone
    /// tests. Leave a quarter of visible free memory for the parent and system.
    pub fn new(wanted: usize) -> io::Result<Self> {
        if wanted == 0 {
            return Err(Error::new(ErrorKind::InvalidInput, "no worker lanes"));
        }
        if !cfg!(target_os = "linux") {
            return Err(Error::new(ErrorKind::Unsupported, "Linux prlimit required"));
        }
        let pool = scheduled_pool()?;
        let headroom = available()?.min(cgroup_headroom()?);
        let budget = pool.min(headroom - headroom.div_ceil(4));
        let count = wanted.min((budget / (2 * GIB)).max(1));
        let (inherited, _) = limits(
            &fs::read_to_string("/proc/self/limits")?,
            "Max address space",
        )?;
        let bytes = (budget / count).min(MAX_CHILD).min(inherited);
        if bytes == 0 {
            return Err(Error::new(
                ErrorKind::OutOfMemory,
                "empty worker memory budget",
            ));
        }
        let workers = Self { count, bytes };
        // Fail before submitting any inputs if the launcher is unavailable,
        // the OS refuses the limits or the sandbox hides process metadata.
        let probe = workers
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
        eprintln!(
            "worker lanes={count} address_space_bytes={bytes} pool_bytes={pool} headroom_bytes={headroom}"
        );
        Ok(workers)
    }

    /// Number of lanes to use when assigning request ordinals.
    pub fn count(&self) -> usize {
        self.count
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

/// Bazel may run a single action even when its reservation exceeds the
/// machine budget. Bound that case using the enclosing cgroup's smallest
/// maximum, measured outside the test namespace on this invocation.
fn scheduled_pool() -> io::Result<usize> {
    let capacity = env::var_os("JILLCLIMB_WORKER_CAPACITY");
    let pool = match env::var("JILLCLIMB_WORKER_MEMORY_MIB") {
        Ok(value) => number(&value)?.checked_mul(MIB).ok_or_else(invalid)?,
        Err(env::VarError::NotPresent) if capacity.is_none() => return Ok(MAX_CHILD),
        Err(env::VarError::NotPresent | env::VarError::NotUnicode(_)) => return Err(invalid()),
    };
    let missing = || Error::new(ErrorKind::InvalidData, "missing outer worker memory limit");
    let record = fs::read_to_string(capacity.ok_or_else(missing)?)?;
    let (host, maximum) = record
        .strip_suffix('\n')
        .and_then(|line| line.split_once(' '))
        .ok_or_else(missing)?;
    let host = number(host)?.checked_mul(MIB).ok_or_else(invalid)?;
    if host == 0 || maximum == "unavailable" {
        return Err(missing());
    }
    if maximum == "max" {
        return Ok(pool);
    }
    let maximum = number(maximum)?;
    // Reserve a third for Bazel and the rest of the system, then leave
    // the test host its full reservation before dividing up child memory.
    let usable = maximum - maximum.div_ceil(3);
    eprintln!("outer_memory_bytes={maximum} host_reserve_bytes={host}");
    Ok(pool.min(usable.saturating_sub(host)))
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

fn available() -> io::Result<usize> {
    let info = fs::read_to_string("/proc/meminfo")?;
    let line = info
        .lines()
        .find_map(|line| line.strip_prefix("MemAvailable:"))
        .ok_or_else(invalid)?;
    let kb = line.trim().strip_suffix(" kB").ok_or_else(invalid)?;
    number(kb)?.checked_mul(1024).ok_or_else(invalid)
}

fn cgroup_headroom() -> io::Result<usize> {
    let groups = fs::read_to_string("/proc/self/cgroup")?;
    let name = groups
        .trim_end_matches('\n')
        .strip_prefix("0::/")
        .ok_or_else(invalid)?;
    if name.contains('\n')
        || Path::new(name)
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(invalid());
    }
    let root = Path::new(CGROUP);
    // Bazel's Linux sandbox can cover the entire cgroup mount. Its scheduler
    // must then account for container limits outside the test namespace.
    if !root.join("cgroup.controllers").try_exists()? {
        if root.join("memory.max").try_exists()? || root.join("memory.current").try_exists()? {
            return Err(invalid());
        }
        eprintln!("cgroup memory controller hidden, using scheduled pool and MemAvailable");
        return Ok(usize::MAX);
    }
    let mut headroom = usize::MAX;
    for path in root.join(name).ancestors() {
        let controllers = fs::read_to_string(path.join("cgroup.controllers"))?;
        match fs::read_to_string(path.join("memory.max")) {
            Ok(maximum) => {
                if maximum.trim() != "max" {
                    let maximum = number(maximum.trim())?;
                    let current = number(fs::read_to_string(path.join("memory.current"))?.trim())?;
                    headroom = headroom.min(maximum.saturating_sub(current));
                }
            }
            // The hierarchy root and groups without an active memory
            // controller have no local maximum. Still check every ancestor.
            Err(error)
                if error.kind() == ErrorKind::NotFound
                    && (path == root || !controllers.split_whitespace().any(|c| c == "memory"))
                    && !path.join("memory.current").try_exists()? => {}
            Err(error) => return Err(error),
        }
        if path == root {
            break;
        }
    }
    Ok(headroom)
}
