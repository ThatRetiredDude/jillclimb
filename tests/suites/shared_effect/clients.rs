//! Paired clients for the public shared buffer contract.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// An ordinary registry key cannot act as a checked host call request.
#[test]
fn key_does_not_identify_an_argument() {
    check(
        r#"
        use jillclimb_interpreter::{HostResult, IsolatedShared, SharedId};

        fn attach(buffer: IsolatedShared<'_>, key: SharedId) -> HostResult {
            HostResult::BindShared(buffer.bind(key))
        }
        "#,
        "HostResult::BindShared(buffer.bind(key))",
        "HostResult::BindShared(key)",
        "E0308",
    );
}

/// The host cannot modify private data while an evaluation is suspended.
#[test]
fn argument_bytes_are_read_only() {
    check(
        r#"
        use jillclimb_interpreter::IsolatedShared;

        fn data(buffer: &IsolatedShared<'_>) {
            let _: &[u8] = buffer.bytes();
        }
        "#,
        "let _: &[u8] = buffer.bytes();",
        "let _: &mut [u8] = buffer.bytes();",
        "E0308",
    );
}

/// Private bytes cannot escape the source view, even if the caller
/// retains the issued binding request.
#[test]
fn private_view_cannot_outlive_the_call() {
    check(
        r#"
        use jillclimb_interpreter::{IsolatedShared, SharedId};

        fn examine(buffer: IsolatedShared<'_>) {
            let data = buffer.bytes();
            let _ = data.len();
            let _ = buffer.bind(SharedId::new(1));
        }
        "#,
        "let _ = buffer.bind(SharedId::new(1));",
        "let _ = buffer.bind(SharedId::new(1)); let _ = data.len();",
        "E0505",
    );
}
