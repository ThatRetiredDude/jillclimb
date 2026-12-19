//@ check-fail
//@ diagnostic-span: 18..33
use willclimb::{EqRef, Host, HostRef, Store};
pub async fn units<H: Host>(store: &mut Store<'_, H>, array: HostRef<EqRef>, _index: usize) {
    let _ = store.array16(_index, 0, 1);
    //~^ ERROR E0308
    let _ = store.write_array16(array, 0, &[0]).await;
}
