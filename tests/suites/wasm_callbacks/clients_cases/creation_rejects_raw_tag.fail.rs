//@ check-fail
//@ diagnostic-span: 12..26
use willclimb::{Host, Store, TagEntry, TagId};
pub fn create<H: Host>(s: &mut Store<'_, H>, _tag: TagEntry, _raw: TagId) {
    drop(s.exception(_raw, &[]));
    //~^ ERROR E0308
}
