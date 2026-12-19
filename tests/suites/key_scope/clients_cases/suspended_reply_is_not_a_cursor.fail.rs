//@ check-fail
//@ diagnostic-span: 12..51
use jillclimb_heap::{HeapHost, Keys};
use jillclimb_key_scope::KeyScope;
pub fn suspend<H: HeapHost>(scope: KeyScope<'_, H>, keys: Keys) {
    let _: Option<Keys> = scope.suspend(keys).ok();
    //~^ ERROR E0308
}
