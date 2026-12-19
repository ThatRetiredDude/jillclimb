//@ check-fail
//@ diagnostic-span: 5..80
use jillclimb_heap::{HeapHost, Keys};
use jillclimb_key_scope::Pending;
pub fn dispatch<H: HeapHost>(call: Pending<'_, H, Keys>) {
    let _ = call.enter(|_, _, _| Ok(())); let _ = call.enter(|_, _, _| Ok(()));
    //~^ ERROR E0382
}
