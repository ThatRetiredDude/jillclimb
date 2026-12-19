//@ check-fail
//@ diagnostic-span: 5..62
use jillclimb_extension_metadata::ChargedBytes;
use willclimb::{Host, Store};
pub async fn copy<'s, H: Host>(store: &mut Store<'s, H>, other: &mut Store<'s, H>, dst: climb_buffer_bytes::LocalWrite<'_>) {
    let paid = ChargedBytes::new(store, &[1]).await.unwrap();
    core::mem::swap(store, other); let _ = paid.copy_to(dst);
    //~^ ERROR E0499
}
