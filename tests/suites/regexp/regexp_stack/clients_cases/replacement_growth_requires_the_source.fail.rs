//@ check-fail
//@ diagnostic-span: 38..68
use jillclimb_regexp_match::Expansion;
use jillclimb_regexp_stack::{MatchAccess, MatchStack};
pub async fn grow<H: MatchAccess>(
    host: &H, stack: &mut MatchStack<'_, H::MatchBuffer>, growth: Expansion
) {
    let mut loan = stack.grow_search(host, growth.need(0).unwrap()).await.unwrap();
    //~^ ERROR E0308
    let (frames, _) = loan.frames(host).unwrap();
    let _ = frames.len();
}
