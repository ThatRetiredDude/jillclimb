//! A native close cannot rewind or replay the outstanding calls.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A close has one owner and advances through the list in reverse order.
#[test]
fn close_cannot_rewind() {
    let client = "pub fn finish(close: jillclimb_iterator_close::CloseAll) { drop(close); }";
    check(client, "drop(close);", "drop(close); drop(close);", "E0382");
    check(client, "drop(close);", "let _ = close.remaining;", "E0616");
}
