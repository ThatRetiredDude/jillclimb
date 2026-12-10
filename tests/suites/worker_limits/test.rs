#![forbid(unsafe_code)]
#![cfg(test)]

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::{env, fs, io};

use jillclimb_worker_limits::Workers;

/// An oversized reservation is refused in the child. A replacement on
/// the same lane has the same guard and the PID the parent supervises.
#[test]
fn enforcement_survives_restart() -> io::Result<()> {
    let workers = Workers::new(4)?;
    assert!(workers.count() > 0 && workers.count() <= 4);
    for _ in 0..2 {
        let child = workers
            .command(env::var_os("WORKER_PROBE").unwrap())
            .arg("refuse")
            .arg(workers.bytes().to_string())
            .stdout(Stdio::piped())
            .spawn()?;
        let pid = child.id();
        let output = child.wait_with_output()?;
        assert!(output.status.success(), "{output:?}");
        assert_eq!(output.stdout, format!("{pid}\n").as_bytes());
    }
    Ok(())
}

/// A smaller scheduled pool shrinks the number of lanes. The soft limit
/// inherited from the parent can only decrease, even if the hard limit is higher.
#[test]
fn respects_pool_and_inherited_soft_limit() -> io::Result<()> {
    let file = PathBuf::from(env::var_os("TEST_TMPDIR").unwrap()).join("inherited");
    fs::write(&file, "1024 max\n")?;
    for (pool, expected) in [("512", 134_217_728), ("64", 67_108_864)] {
        let output = Command::new("/usr/bin/prlimit")
            .args(["--as=134217728:268435456", "--"])
            .arg(env::var_os("WORKER_PROBE").unwrap())
            .arg("plan")
            .env("JILLCLIMB_WORKER_MEMORY_MIB", pool)
            .env("JILLCLIMB_WORKER_CAPACITY", &file)
            .output()?;
        assert!(output.status.success(), "{output:?}");
        assert_eq!(output.stdout, format!("1 {expected}\n").as_bytes());
    }
    Ok(())
}

/// Empty or malformed settings must fail before any input can be submitted.
#[test]
fn rejects_invalid_requests() -> io::Result<()> {
    assert_eq!(
        Workers::new(0).unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );
    let file = PathBuf::from(env::var_os("TEST_TMPDIR").unwrap()).join("invalid");
    fs::write(&file, "1024 max\n")?;
    for setting in ["", "0", "-1", "18446744073709551615"] {
        let output = Command::new(env::var_os("WORKER_PROBE").unwrap())
            .arg("invalid")
            .env("JILLCLIMB_WORKER_MEMORY_MIB", setting)
            .env("JILLCLIMB_WORKER_CAPACITY", &file)
            .output()?;
        assert!(output.status.success(), "{output:?}");
    }
    Ok(())
}

/// An enclosing limit hidden by the sandbox tightens even a large reservation.
/// Missing evidence, zero room for workers and invalid records cannot start one.
#[test]
fn outer_container_limit() -> io::Result<()> {
    let file = PathBuf::from(env::var_os("TEST_TMPDIR").unwrap()).join("outer");
    let mut command = Command::new(env::var_os("WORKER_PROBE").unwrap());
    command
        .arg("invalid")
        .env("JILLCLIMB_WORKER_MEMORY_MIB", "12288");
    assert!(command.status()?.success());
    command.env("JILLCLIMB_WORKER_CAPACITY", &file);
    assert!(command.status()?.success());
    for text in [
        "",
        "1024 unavailable\n",
        "1024 1610612736\n",
        "1024 0\n",
        "0 max\n",
        "1024 max\n1024 0\n",
        "1024 18446744073709551616\n",
    ] {
        fs::write(&file, text)?;
        assert!(command.status()?.success(), "{text:?}");
    }
    // Two thirds of 1632 MiB leaves 64 MiB after the host reservation.
    fs::write(&file, "1024 1711276032\n")?;
    let output = Command::new(env::var_os("WORKER_PROBE").unwrap())
        .arg("plan")
        .env("JILLCLIMB_WORKER_MEMORY_MIB", "12288")
        .env("JILLCLIMB_WORKER_CAPACITY", &file)
        .output()?;
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"1 67108864\n");
    command.env_remove("JILLCLIMB_WORKER_MEMORY_MIB");
    assert!(command.status()?.success());
    Ok(())
}

/// The preflight walks the enclosing hierarchy, including ancestors of a
/// locally unbounded group. Bad membership and missing controller data fail.
#[test]
fn enclosing_cgroup_maximum() -> io::Result<()> {
    let dir = PathBuf::from(env::var_os("TEST_TMPDIR").unwrap()).join("cgroups");
    let child = dir.join("child");
    let leaf = child.join("leaf");
    fs::create_dir_all(&leaf)?;
    let membership = dir.join("membership");
    fs::write(&membership, "0::/child/leaf\n")?;
    let mut read = Command::new("/bin/bash");
    read.args(["-c", r#"source "$1"; cgroup_maximum "$2" "$3""#, "probe"])
        .arg(env::var_os("WORKER_STATUS_SCRIPT").unwrap())
        .arg(&dir)
        .arg(&membership);
    for path in [&dir, &child, &leaf] {
        fs::write(path.join("cgroup.controllers"), "cpu memory\n")?;
        fs::write(path.join("memory.max"), "max\n")?;
    }
    for (path, value, expected) in [
        (&child, "max", "max"),
        (&dir, "900", "900"),
        (&child, "1000", "900"),
        (&dir, "1100", "1000"),
        (&leaf, "1001", "1000"),
        (&leaf, "0", "0"),
    ] {
        fs::write(path.join("memory.max"), value)?;
        let result = read.output()?;
        assert!(result.status.success());
        assert_eq!(result.stdout, format!("{expected}\n").as_bytes());
    }
    fs::write(child.join("memory.max"), "-1")?;
    assert!(!read.output()?.status.success());
    fs::remove_file(child.join("memory.max"))?;
    assert!(!read.output()?.status.success());
    fs::write(child.join("cgroup.controllers"), "cpu\n")?;
    assert!(read.output()?.status.success());
    for path in ["0::/../other", "0::/missing", "0::/\n1:memory:/"] {
        fs::write(&membership, path)?;
        assert!(!read.output()?.status.success(), "{path:?}");
    }
    Ok(())
}
