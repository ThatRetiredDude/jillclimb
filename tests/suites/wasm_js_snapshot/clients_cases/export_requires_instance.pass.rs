//@ check-pass
use willclimb::{Host, Instance, Store};
pub fn lookup<H: Host>(store: &Store<'_, H>, instance: Instance) {
    let _ = store.export_at(instance, 0);
}
