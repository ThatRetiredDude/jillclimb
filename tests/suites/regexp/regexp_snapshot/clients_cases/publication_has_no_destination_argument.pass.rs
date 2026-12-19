//@ check-pass
use jillclimb_regexp::{CheckedSyntax, ValidatedSyntax};
pub fn finish(result: CheckedSyntax<'_>, other: &mut ValidatedSyntax) {
    result.publish();
}
