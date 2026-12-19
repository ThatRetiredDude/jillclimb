//@ check-pass
use jillclimb_regexp::{CheckedSyntax, PendingSyntax};
pub fn publish(checked: CheckedSyntax<'_>, pending: PendingSyntax<'_>) {
    CheckedSyntax::publish(checked);
}
