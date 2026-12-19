//@ check-fail
//@ diagnostic-span: 5..26
use jillclimb_regexp::{CheckedSyntax, ValidatedSyntax};
pub fn finish(result: CheckedSyntax<'_>, other: &mut ValidatedSyntax) {
    result.publish(other);
    //~^ ERROR E0061
}
