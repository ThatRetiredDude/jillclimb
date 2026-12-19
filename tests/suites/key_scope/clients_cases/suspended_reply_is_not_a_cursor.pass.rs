//@ check-pass
use jillclimb_heap::{HeapHost, Keys};
use jillclimb_key_scope::KeyScope;
pub fn suspend<H: HeapHost>(scope: KeyScope<'_, H>, keys: Keys) {
    let _: Option<jillclimb_heap::KeyReply> = scope.suspend(keys).ok();
}
