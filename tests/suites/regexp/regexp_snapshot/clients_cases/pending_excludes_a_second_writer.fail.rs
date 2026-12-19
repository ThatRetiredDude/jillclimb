//@ check-fail
//@ diagnostic-span: 5..44
use jillclimb_regexp::{Flags, ValidatedSyntax};
pub fn check(cache: &mut ValidatedSyntax, flags: Flags) {
    let check = cache.missing(&[], flags);
    let second = cache.missing(&[], flags);
    //~^ ERROR E0499
    drop(check);
}
