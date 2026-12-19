//@ check-fail
//@ diagnostic-span: 40..63
use jillclimb_heap::HeapHost;
use jillclimb_policy::Budget;
use jillclimb_regexp_instance::MatchIndex;
use jillclimb_regexp_result::Found;
use jillclimb_value::{ObjectId, PropertyKey};
async fn publish<H: HeapHost>(
    host: &H, budget: &mut Budget, found: Found<'_, '_, '_, H>, last: MatchIndex,
    _elsewhere: (ObjectId, PropertyKey),
) {
    if let Ok(pending) = found.prepare(host, Some(_elsewhere)).await {
    //~^ ERROR E0308
        let _ = pending.commit(host, budget);
    }
}
