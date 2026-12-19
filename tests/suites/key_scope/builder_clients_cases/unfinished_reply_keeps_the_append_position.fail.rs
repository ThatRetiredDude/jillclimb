//@ check-fail
//@ diagnostic-span: 19..50
use jillclimb_heap::{HeapHost, KeyBuilder};
use jillclimb_key_scope::KeyScope;
pub fn suspend<H: HeapHost>(scope: KeyScope<'_, H>, builder: KeyBuilder) {
    let _ = scope.suspend_builder(builder.keys());
    //~^ ERROR E0308
}
