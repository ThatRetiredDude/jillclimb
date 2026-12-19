//@ check-fail
//@ diagnostic-span: 17..56
use jillclimb_heap::{Heap,HeapHost};
use jillclimb_iterable_entries::Source;
use jillclimb_policy::Budget;
use jillclimb_value::Value;
pub async fn group<H:HeapHost>(
    host:&H, budget:&mut Budget, heap:&mut Heap<H>,
    items:Value, callback:Value, _other:Value
) {
    if let Ok(Some(source)) = Source::group_by(heap, items, callback) {
        let _ = source.open(host, budget, heap, _other).await;
        //~^ ERROR E0061
    }
}
