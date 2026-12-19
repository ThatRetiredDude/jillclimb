//@ check-fail
//@ diagnostic-span: 11..30
use jillclimb_policy::Budget;
use jillclimb_regexp_stack::{MatchAccess, MatchStack};
pub async fn probe<H: MatchAccess>(host: &H, payer: &mut Budget, peer: &mut Budget) {
    let mut stack = MatchStack::<H::MatchBuffer>::new(host, payer).unwrap();
    stack.grow(host, 1).await.unwrap();
    peer.poll(host).unwrap();
    stack.grow(host, peer, 2).await.unwrap();
    //~^ ERROR E0061
}
