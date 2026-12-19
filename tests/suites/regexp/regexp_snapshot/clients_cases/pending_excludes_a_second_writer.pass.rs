//@ check-pass
use jillclimb_regexp::{Flags, ValidatedSyntax};
pub fn check(cache: &mut ValidatedSyntax, flags: Flags) {
    let check = cache.missing(&[], flags);
    let second = ();
    drop(check);
}
