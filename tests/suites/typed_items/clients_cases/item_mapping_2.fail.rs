//@ check-fail
//@ diagnostic-span: 18..66
use jillclimb_typed_items::Resume;
use jillclimb_heap_test_host::Local;
use jillclimb_view_access::Views;
use jillclimb_value::{ObjectId,Value};

async fn finish(next: Resume, v: &mut Views<'_, Local>, _other: ObjectId, value: Value) {
    let _ = next.resume(v, &[], Some((_other, value)), Ok(value)).await;
    //~^ ERROR E0061
}
