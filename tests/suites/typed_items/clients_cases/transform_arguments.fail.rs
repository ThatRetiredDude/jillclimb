//@ check-fail
//@ diagnostic-span: 18..51
use jillclimb_typed_transform::Resume;
use jillclimb_call::Call;
use jillclimb_heap_test_host::Local;
use jillclimb_view_access::Views;
use jillclimb_value::Value;

async fn finish(next: Resume, v: &mut Views<'_, Local>, _call: Call<'_>, work: &mut [Value], value: Value) {
    let _ = next.resume(v, _call, work, Ok(value)).await;
    //~^ ERROR E0061
}
