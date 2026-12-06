//! Collect per-process LLVM profiles in the Bazel test action's private outputs.
#![forbid(unsafe_code)]

use std::env;
use std::error::Error;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{self, Command, ExitCode};

use coverage::{Action, sha256};

const CHILD: &str = "JILLCLIMB_COVERAGE_CHILD";
const DIRECTORY: &str = "JILLCLIMB_COVERAGE_DIRECTORY";

fn main() -> Result<ExitCode, Box<dyn Error>> {
    let mut args = env::args_os().skip(1);
    if let Some(child) = env::var_os(CHILD) {
        // exec preserves the PID, pipes, argv and the parent's ability to kill and reap.
        // A PID reused within an action must fail before LLVM overwrites its profile.
        let dir = PathBuf::from(env::var(DIRECTORY)?);
        let record = File::create_new(dir.join(format!("{}.child", process::id())));
        let error = match record {
            Ok(mut file) => {
                writeln!(file, "{}", child.to_str().ok_or("non-UTF-8 child")?)?;
                Command::new(child).args(args).exec()
            }
            Err(error) => error,
        };
        // A test may expect nonzero child status. A failed launch must still
        // invalidate collection, even if this PID already has a good profile.
        File::create_new(dir.join("launch-failed"))?;
        return Err(error.into());
    }

    let binary = args.next().ok_or("expected a Bazel test binary")?;
    let mut command = Command::new(&binary);
    command.args(args);
    let mut magic = [0; 4];
    File::open(&binary)?.read_exact(&mut magic)?;
    if &magic != b"\x7fELF" {
        // Bazel also runs the shell-based rustfmt and Clippy checks.
        return Err(command.exec().into());
    }

    let dir = PathBuf::from(env::var("TEST_UNDECLARED_OUTPUTS_DIR")?).join("llvm");
    if !dir.is_absolute() || dir.to_str().is_none_or(|s| s.contains('%')) {
        return Err("invalid profile directory".into());
    }
    let run = env::var("JILLCLIMB_COVERAGE_RUN").unwrap_or_default();
    let target = env::var("TEST_TARGET")?;
    let index = env::var("TEST_SHARD_INDEX").unwrap_or_else(|_| "0".into());
    let count = env::var("TEST_TOTAL_SHARDS").unwrap_or_else(|_| "1".into());
    fs::create_dir(&dir)?;
    command.env("LLVM_PROFILE_FILE", dir.join("%p-%b.profraw"));
    let key = env::var("JILLCLIMB_TEST_PROGRAM").unwrap_or_else(|_| "EMBEDDER".into());
    let child = env::var_os(&key);
    let names = std::iter::once(&binary).chain(child.as_ref());
    File::create_new(dir.join("programs.sha256"))?
        .write_all(&sha256(&env::current_dir()?, names)?)?;
    if let Some(child) = child {
        command
            .env(key, env::current_exe()?)
            .env(CHILD, child)
            .env(DIRECTORY, &dir);
    }
    let mut test = command.spawn()?;
    let pid = test.id();
    let status = test.wait()?;
    let code = u8::try_from(status.code().ok_or("test killed by signal")?)?;
    Action {
        run: &run,
        target: &target,
        index: index.parse()?,
        shards: count.parse()?,
    }
    .seal(&dir, pid, code)?;
    Ok(ExitCode::from(code))
}
