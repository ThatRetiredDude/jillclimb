//@ check-fail
//@ diagnostic-span: 17..58
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_snapshot::{Decoder, Reader};
use jillclimb_value::ObjectId;

pub fn restore<H: HeapHost, R: Reader>(heap: &mut Heap<H>, input: &mut Decoder<'_, H, R>,
                                      id: ObjectId, kind: ObjectKind, host: &H, budget: &mut jillclimb_policy::Budget) {
    if let Ok(mut index) = heap.index_job_realms(input) {
        let _ = heap.replace_kind(host, budget, id, kind);
        //~^ ERROR E0499
        let _ = index.indexed_job_realm(id);
        let _ = heap.replace_kind(host, budget, id, kind);
    }
}
