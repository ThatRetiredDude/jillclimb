//@ check-fail
//@ diagnostic-span: 26..68
use jillclimb_typed_factory::Method;
use jillclimb_call::Call;
use jillclimb_heap_test_host::Local;
use jillclimb_view_access::Views;
use jillclimb_value::ObjectId;
async fn start(v: &mut Views<'_, Local>, call: Call<'_>, id: ObjectId) {
    let _ = Method::From.begin(v, call, |_,_,x|Ok(x==id), Some(id)).await;
    //~^ ERROR E0061
}
