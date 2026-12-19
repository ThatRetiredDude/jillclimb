//@ check-fail
//@ diagnostic-span: 13..54
#![no_std]
use jillclimb_array_join::{Resume, resume};
use jillclimb_bigint_store::BigIntHost;
use jillclimb_buffers::BufferHost;
use jillclimb_call::Call;
use jillclimb_heap::HeapHost;
use jillclimb_value::Value;
use jillclimb_view_access::Views;
pub async fn reply<H>(
    views: &mut Views<'_, H>, slots: &mut [Value], next: Resume,
    answer: Result<Value, Value>, other: Call<'_>,
) where H: HeapHost + BufferHost + BigIntHost {
    let _ = other;
    let _ = resume(views, other, slots, next, answer).await;
    //~^ ERROR E0061
}
