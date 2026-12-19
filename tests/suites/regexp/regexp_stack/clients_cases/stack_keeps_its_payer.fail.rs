//@ check-fail
//@ diagnostic-span: 5..15
use jillclimb_policy::Budget;
use jillclimb_regexp_stack::{MatchAccess, MatchStack};
pub async fn probe<H: MatchAccess>(host: &H, payer: &mut Budget, peer: &mut Budget) {
    let mut stack = MatchStack::<H::MatchBuffer>::new(host, payer).unwrap();
    stack.grow(host, 1).await.unwrap();
    payer.poll(host).unwrap();
    //~^ ERROR E0499
    stack.grow(host, 2).await.unwrap();
}
