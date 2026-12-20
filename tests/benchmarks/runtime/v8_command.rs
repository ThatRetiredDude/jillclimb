use std::env::{self, VarError};
use std::process::Command;

pub fn worker() -> Result<Command, VarError> {
    let mut cmd = Command::new(env::var("NODE")?);
    cmd.env_remove("NODE_OPTIONS")
        .args([
            "--jitless",
            "--no-lazy",
            "--disable-warning=ExperimentalWarning",
            "--experimental-vm-modules",
            "--unhandled-rejections=strict",
        ])
        .arg(env::var("V8_SCRIPT")?);
    Ok(cmd)
}
