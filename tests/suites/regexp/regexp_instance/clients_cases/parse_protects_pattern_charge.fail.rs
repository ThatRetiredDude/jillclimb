//@ check-fail
//@ diagnostic-span: 19..34
use jillclimb_policy::Budget;
use jillclimb_regexp_host::PatternAccess;
use jillclimb_regexp_instance::PatternSource;
pub async fn parse(host: &impl PatternAccess, budget: &mut Budget) {
    let source = PatternSource::new(&[], &[]).unwrap();
    let mut storage = None;
    let prepared = source.reserve(host, budget, &mut storage).await.unwrap();
    let (pattern, meter) = prepared.parse_original(host).await.unwrap();
    let _ = meter.shrink::<()>(1);
    //~^ ERROR E0599
    let _ = pattern.captures();
}
