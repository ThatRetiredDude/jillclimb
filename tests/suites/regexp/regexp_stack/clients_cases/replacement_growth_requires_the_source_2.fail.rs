//@ check-fail
//@ diagnostic-span: 5..55
use jillclimb_regexp_match::Expansion;
use jillclimb_regexp_stack::{MatchAccess, MatchStack};
pub async fn grow<H: MatchAccess>(
    host: &H, stack: &mut MatchStack<'_, H::MatchBuffer>, growth: Expansion
) {
    let mut loan = stack.grow_search(host, growth).await.unwrap();
    let (frames, _) = loan.frames(host).unwrap();
    stack.frames(host).unwrap(); let _ = frames.len();
    //~^ ERROR E0499
}
