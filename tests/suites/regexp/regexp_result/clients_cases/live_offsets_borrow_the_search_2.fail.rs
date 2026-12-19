//@ check-fail
//@ diagnostic-span: 9..32
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::Host;
use jillclimb_regexp::Pattern;
use jillclimb_regexp_exec::{MatchAccess, MatchStack};
use jillclimb_regexp_instance::MatchIndex;
use jillclimb_regexp_result::Found;
use jillclimb_value::Value;

async fn lookup<H>(
    host: &H, stack: &mut MatchStack<'_, H::MatchBuffer>, heap: &mut Heap<H>,
    input: Value, last: MatchIndex, pattern: Pattern<'_>,
) where H: HeapHost + MatchAccess<MatchError = <H as Host>::Error> {
    if let Ok(Some(found)) = Found::search(host, stack, heap, input, pattern, 0).await {
        let _ = stack.budget();
        //~^ ERROR E0499
        let _ = found.prepare(host, last).await;
    }
}
