//! Rust reports derive errors at the invocation, so each edit spans one item.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::{check, check_message};

const MODE: &str = "#[derive(jillclimb_snapshot_derive::Snapshot)] \
    pub enum Mode { #[snapshot(tag = 7)] Read, #[snapshot(tag = 2)] Write }";
const SPAN: &str = "#[derive(jillclimb_snapshot_derive::Snapshot)] \
    pub struct Span { start: u32, end: u32 }";

/// Declaration order must never supply a missing wire tag.
#[test]
fn explicit_tags() {
    check_message(
        MODE,
        MODE,
        &MODE.replace("#[snapshot(tag = 2)] ", ""),
        "each variant needs an explicit #[snapshot(tag = N)]",
    );
}

/// Each tag must identify exactly one variant.
#[test]
fn distinct_tags() {
    check_message(
        MODE,
        MODE,
        &MODE.replace("tag = 2", "tag = 7"),
        "duplicate snapshot tag",
    );
}

/// Renaming cannot alias a sibling's persisted field.
#[test]
fn distinct_names() {
    check_message(
        SPAN,
        SPAN,
        &SPAN.replace("end:", r#"#[snapshot(rename = "start")] end:"#),
        "duplicate snapshot name",
    );
}

/// Opting into validation requires a handwritten validator.
#[test]
fn missing_validator() {
    check(
        SPAN,
        SPAN,
        &SPAN.replace("pub struct", "#[snapshot(validate)] pub struct"),
        "E0277",
    );
}
