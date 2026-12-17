#![forbid(unsafe_code)]
#![cfg(test)]

/// Check all Core scripts without the frame budget that only
/// `//tests/suites/willclimb:exhaustion` needs.
#[test]
fn core() {
    jillclimb_wasm::suite(false);
}

/// Import every valid module through the cache. Restore each store halfway
/// through the script and again at the end, checking every checkpoint and record.
#[test]
fn core_from_cache() {
    jillclimb_wasm::suite(true);
}
