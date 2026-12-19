//@ check-pass
use jillclimb_regexp::PendingSyntax;
pub fn inspect(mut pending: PendingSyntax<'_>) {
    let _ = pending.source();
}
