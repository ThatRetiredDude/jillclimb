//! Materialize checked fixtures in a Bazel action, before either engine runs.
//! JSON cases contain the original bytes. Modules use NUL-separated UTF-8
//! fields. Only the first field is compiled. The output digest and expected
//! trace stay on the host. The guest mock decodes later fields on demand.
#![forbid(unsafe_code)]

mod generator;

use anyhow::{Context, Result, ensure};

use crate::generator::materialize;

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let dir = args.next().context("expected output directory")?.into();
    ensure!(args.next().is_none(), "expected one output directory");
    materialize(dir)
}
