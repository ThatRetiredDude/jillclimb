//@ check-fail
//@ diagnostic-span: 16..30
use jillclimb_heap::{RawJsonId, Strings};
pub async fn read(id: RawJsonId, strings: Strings<'_>) {
    let _ = id.units(strings);
    //~^ ERROR E0599
}
