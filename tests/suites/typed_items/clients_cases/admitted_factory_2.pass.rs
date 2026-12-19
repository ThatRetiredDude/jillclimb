//@ check-pass
use jillclimb_typed_factory::Resume;
use jillclimb_call::Call;
use jillclimb_heap_test_host::Local;
use jillclimb_view_access::Views;
use jillclimb_value::Value;
async fn finish(v: &mut Views<'_, Local>, call: Call<'_>, next: Resume, value: Value) {
    let _ = next.resume(v, call.args, &mut [], Ok(value)).await;
}
