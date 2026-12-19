//@ check-fail
//@ diagnostic-span: 13..70
use jillclimb_call::Call;
use jillclimb_collection::{CollectionAccess, Collections};
use jillclimb_collection_builtin::{resume, Resume};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::{Budget, Host};
use jillclimb_value::Value;

pub async fn finish<H: HeapHost + CollectionAccess<CollectionError = <H as Host>::Error>>(
    host: &H, budget: &mut Budget, heap: &mut Heap<H>, tables: &mut Collections<H>,
    next: Resume, other: Call<'_>, value: Value,
) {
    let _ = other;
    let _ = resume(host, budget, heap, tables, next, other, Ok(value)).await;
    //~^ ERROR E0061
}
