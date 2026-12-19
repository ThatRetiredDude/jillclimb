//@ check-fail
//@ diagnostic-span: 16..33
use willclimb::{Extern, Host, Store, TagEntry};
pub fn make<H: Host>(store: &mut Store<'_, H>, _export: Extern, _tag: TagEntry) {
    drop(store.exception(_export, &[]));
    //~^ ERROR E0308
}
