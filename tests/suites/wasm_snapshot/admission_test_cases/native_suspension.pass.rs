//@ check-pass
use willclimb::{Host, Store, Suspension};

pub fn select<H: Host>(store: &mut Store<'_, H>, ticket: &Suspension) {
    let _ = store.reply_to(ticket);
    let _ = store.abandon(ticket);
}
