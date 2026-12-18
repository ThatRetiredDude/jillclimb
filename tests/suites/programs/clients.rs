//! External clients of retained adapter installation.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Clients may execute a retained adapter, but cannot designate arbitrary
/// guest bytecode as an adapter by wrapping its code ID.
#[test]
fn cannot_forge_adapter() {
    check(
        r#"
        use jillclimb_programs::{AdapterId, CodeId};

        fn client(adapter: AdapterId) -> AdapterId {
            let _code: CodeId = adapter.code();
            adapter
        }
        "#,
        "            adapter",
        "            AdapterId(_code)",
        "E0423",
    );
}
