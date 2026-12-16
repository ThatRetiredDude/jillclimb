//! Fresh processes for the pinned JS shells. Never accept source from result files.
#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context, Result, ensure};

static NEXT: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Copy, Debug)]
pub enum Engine {
    V8,
    Jsc,
    SpiderMonkey,
}

impl Engine {
    /// Isolate mutations between tests and bound hangs and shell diagnostics.
    /// Use a file because the harness plus fixture can exceed `ARG_MAX`.
    pub fn run(self, script: &str) -> Result<String> {
        let name = match self {
            Self::V8 => "V8",
            Self::Jsc => "JSC",
            Self::SpiderMonkey => "SPIDERMONKEY",
        };
        let dir = PathBuf::from(env::var_os("TEST_TMPDIR").context("missing TEST_TMPDIR")?);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!("{id}.cjs"));
        let log = path.with_extension("out");
        let mut command = Command::new("/usr/bin/prlimit");
        command
            .env_clear()
            .args([
                "--core=0",
                "--fsize=65536",
                "--",
                "/usr/bin/timeout",
                "-k",
                "1",
                "10",
            ])
            .arg(env::var_os(name).context("missing engine path")?);
        match self {
            Self::V8 => {
                command.args(["--permission", "--experimental-vm-modules", "--no-warnings"]);
            }
            Self::Jsc => {
                command.arg("--no-install");
            }
            Self::SpiderMonkey => {
                command.args(["--fuzzing-safe", "--cpu-count=1"]);
            }
        }
        fs::write(
            &path,
            format!("globalThis.print ??= console.log.bind(console);\n{script}"),
        )?;
        let output = fs::File::create(&log)?;
        let status = command
            .arg(&path)
            .stdout(output.try_clone()?)
            .stderr(output)
            .status()?;
        let result = fs::read_to_string(&log)?;
        fs::remove_file(path)?;
        fs::remove_file(log)?;
        let observation = result.trim();
        if status.code() == Some(124) {
            return Ok("timed out".into());
        }
        ensure!(
            status.success(),
            "shell {status}: {}",
            observation.lines().next().unwrap_or("")
        );
        ensure!(!observation.is_empty(), "shell produced no output");
        Ok(observation.chars().take(500).collect())
    }
}
