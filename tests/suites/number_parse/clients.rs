//! The numeric scanner commits its final rounding exactly once.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A continuation cannot feed more digits after publishing the number.
#[test]
fn finished_token_cannot_resume() {
    check(
        "use jillclimb_number_parse::StringNumber;
         pub fn consume(mut token: StringNumber, unit: u16) -> f64 {
             token.push(unit); token.finish()
         }",
        "token.push(unit); token.finish()",
        "let value = token.finish(); token.push(unit); value",
        "E0382",
    );
}
