//@ check-fail
//@ diagnostic-span: 20..37
use jillclimb_regexp::{CheckedSyntax, PendingSyntax};
pub fn publish(checked: CheckedSyntax<'_>, pending: PendingSyntax<'_>) {
    CheckedSyntax::publish(pending);
    //~^ ERROR E0308
}
