//@ check-fail
//@ diagnostic-span: 13..52
use jillclimb_coerce::Text;
use jillclimb_heap::HeapHost;
use jillclimb_policy::Budget;
use jillclimb_regexp_species::PendingMatcher;
pub fn publish<H: HeapHost>(
    pending: PendingMatcher<'_, H>, _host: &H, _budget: &mut Budget, subject: &Text
) {
    let _ = pending.commit(_host, _budget, subject);
    //~^ ERROR E0061
}
