//@ check-fail
//@ diagnostic-span: 13..48
use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_call::Call;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_number_format_call::{Resume, resume};
use jillclimb_policy::Budget;
use jillclimb_value::Value;
pub async fn reply<H>(h: &H, b: &mut Budget, a: &mut Heap<H>, t: &mut BigInts<H>,
                      s: Resume, _other: Call<'_>, v: Value)
where H: HeapHost + BigIntHost {
    let _ = resume(h, b, a, t, s, _other, Ok(v)).await;
    //~^ ERROR E0061
}
