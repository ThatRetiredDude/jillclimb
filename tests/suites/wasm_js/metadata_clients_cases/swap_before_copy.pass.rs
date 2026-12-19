//@ check-pass
use jillclimb_extension_metadata::ChargedBytes;
use willclimb::{Host, Store};
pub async fn copy<'s, H: Host>(store: &mut Store<'s, H>, other: &mut Store<'s, H>, dst: climb_buffer_bytes::LocalWrite<'_>) {
    let paid = ChargedBytes::new(store, &[1]).await.unwrap();
    let _ = paid.copy_to(dst);
}
