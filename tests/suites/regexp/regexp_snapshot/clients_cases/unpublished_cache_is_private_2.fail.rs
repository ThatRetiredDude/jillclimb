//@ check-fail
//@ diagnostic-span: 5..26
use jillclimb_regexp::PendingSyntax;
pub fn inspect(mut pending: PendingSyntax<'_>) {
    pending.source = &[];
    //~^ ERROR E0616
}
