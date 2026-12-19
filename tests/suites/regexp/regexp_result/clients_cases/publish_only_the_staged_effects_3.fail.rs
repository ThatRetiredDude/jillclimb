//@ check-fail
//@ diagnostic-span: 25..51
use jillclimb_heap::HeapHost;
use jillclimb_policy::Budget;
use jillclimb_regexp_instance::MatchIndex;
use jillclimb_regexp_result::Found;
use jillclimb_value::{ObjectId, PropertyKey};
async fn publish<H: HeapHost>(
    host: &H, budget: &mut Budget, found: Found<'_, '_, '_, H>, last: MatchIndex,
    _elsewhere: (ObjectId, PropertyKey),
) {
    if let Ok(pending) = found.prepare(host, last).await {
        let _ = pending.commit(host, budget, None);
        //~^ ERROR E0061
    }
}
