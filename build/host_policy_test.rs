#![cfg(test)]

/// Host crates can choose their own unsafe-code policy.
#[test]
fn host_can_declare_unsafe_code() {
    unsafe fn probe() {}
    let _: unsafe fn() = probe;
}
