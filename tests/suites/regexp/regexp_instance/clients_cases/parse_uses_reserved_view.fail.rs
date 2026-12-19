//@ check-fail
//@ diagnostic-span: 13..38
use jillclimb_regexp_host::{PatternAccess, PatternSlot};
use jillclimb_regexp_instance::PatternSource;
use jillclimb_policy::Budget;
pub async fn parse(host: &impl PatternAccess, budget: &mut Budget, raw: &mut [PatternSlot]) {
    let source = PatternSource::new(&[], &[]).unwrap();
    let mut storage = None;
    let prepared = source.reserve(host, budget, &mut storage).await.unwrap();
    let _ = prepared.parse(host, raw).await;
    //~^ ERROR E0061
}
