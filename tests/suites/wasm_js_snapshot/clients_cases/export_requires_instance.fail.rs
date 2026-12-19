//@ check-fail
//@ diagnostic-span: 13..46
use willclimb::{Host, Instance, Store};
pub fn lookup<H: Host>(store: &Store<'_, H>, instance: Instance) {
    let _ = store.export_at(instance.index(), 0);
    //~^ ERROR E0308
}
