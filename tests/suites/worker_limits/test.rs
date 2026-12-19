#![forbid(unsafe_code)]
#![cfg(test)]

use std::process::{Command, Stdio};
use std::{env, io};

use jillclimb_worker_limits::WorkerLimits;

/// An oversized reservation is refused in the child. A replacement on
/// the same shard has the same guard and the PID the parent supervises.
#[test]
fn enforcement_survives_restart() -> io::Result<()> {
    let limits = WorkerLimits::new()?;
    for _ in 0..2 {
        let child = limits
            .command(env::var_os("WORKER_PROBE").unwrap())
            .arg("refuse")
            .arg(limits.bytes().to_string())
            .stdout(Stdio::piped())
            .spawn()?;
        let pid = child.id();
        let output = child.wait_with_output()?;
        assert!(output.status.success(), "{output:?}");
        assert_eq!(output.stdout, format!("{pid}\n").as_bytes());
    }
    Ok(())
}

/// A lower inherited soft limit wins even when the hard limit is higher.
/// A control can tighten the worker cap but cannot lift it above 3 GiB.
#[test]
fn respects_process_limits() -> io::Result<()> {
    let limit = WorkerLimits::new()?.bytes();
    assert!(limit <= 3 * 1024 * 1024 * 1024);
    let output = Command::new(env::var_os("WORKER_PROBE").unwrap())
        .arg("plan")
        .env("JILLCLIMB_WORKER_MEMORY_MIB", "4096")
        .output()?;
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, format!("{limit}\n").as_bytes());
    for (cap, expected) in [("512", 134_217_728), ("64", 67_108_864)] {
        let output = Command::new("/usr/bin/prlimit")
            .args(["--as=134217728:268435456", "--"])
            .arg(env::var_os("WORKER_PROBE").unwrap())
            .arg("plan")
            .env("JILLCLIMB_WORKER_MEMORY_MIB", cap)
            .output()?;
        assert!(output.status.success(), "{output:?}");
        assert_eq!(output.stdout, format!("{expected}\n").as_bytes());
    }
    Ok(())
}

/// An invalid control must fail before a child can evaluate any input.
#[test]
fn rejects_invalid_requests() -> io::Result<()> {
    for setting in ["", "0", "-1", "18446744073709551615"] {
        let output = Command::new(env::var_os("WORKER_PROBE").unwrap())
            .arg("invalid")
            .env("JILLCLIMB_WORKER_MEMORY_MIB", setting)
            .output()?;
        assert!(output.status.success(), "{output:?}");
    }
    Ok(())
}
