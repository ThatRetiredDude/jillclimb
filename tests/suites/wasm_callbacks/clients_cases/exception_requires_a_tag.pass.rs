//@ check-pass
use willclimb::{FuncAddr, Host, Store, TagEntry};
pub async fn create<H: Host>(s: &mut Store<'_, H>, tag: TagEntry, _f: FuncAddr) {
    let _ = s.exception(tag, &[]).await;
}
