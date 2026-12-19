//@ check-pass
use jillclimb_typed_create::{Creation, Layout};
use jillclimb_value::Value;
use jillclimb_view_access::Views;
use jillclimb_heap_test_host::Local;
pub fn create<'a>(layout: Layout, state: &mut Views<'_, Local>, values: &'a [Value]) -> Creation<'a> {
    layout.list(state, values).unwrap()
}
