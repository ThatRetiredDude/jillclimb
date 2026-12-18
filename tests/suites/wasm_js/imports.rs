//! Compile-time constraints on adapter import collection.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

const CLIENT: &str = "
use willclimb::{Error, Host, ImportBuilder};
pub async fn instantiate<H: Host>(builder: ImportBuilder<'_, '_, H>) -> Result<(), Error> {
    let imports = builder.finish()?; imports.link().await?;
    Ok(())
}";

/// A partially collected list cannot start an instance.
#[test]
fn require_complete_imports() {
    check(
        CLIENT,
        "let imports = builder.finish()?; imports.link()",
        "builder.link()",
        "E0599",
    );
}

/// Completion consumes the builder and prevents later changes to the list.
#[test]
fn cannot_append_after_collection() {
    check(
        CLIENT,
        "imports.link()",
        "let mut builder = builder; builder.immutable(willclimb::Value::I32(0))?; imports.link()",
        "E0382",
    );
}

/// Each list can start at most one instance, including its start side effects.
#[test]
fn cannot_reuse_imports() {
    check(
        CLIENT,
        "imports.link().await?",
        "imports.link().await?; imports.link().await?",
        "E0382",
    );
}
