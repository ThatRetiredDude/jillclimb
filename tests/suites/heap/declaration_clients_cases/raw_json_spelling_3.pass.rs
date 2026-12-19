//@ check-pass
use jillclimb_heap::{RawJsonId, Strings};
pub async fn read(id: RawJsonId, strings: Strings<'_>) {
    let _ = id.resolve::<()>(strings, || Ok(())).await;
}
