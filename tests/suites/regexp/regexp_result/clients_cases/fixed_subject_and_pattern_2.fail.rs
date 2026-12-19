//@ check-fail
//@ diagnostic-span: 19..46
use jillclimb_heap::HeapHost;
use jillclimb_regexp::Pattern;
use jillclimb_regexp_instance::MatchIndex;
use jillclimb_regexp_result::Found;
use jillclimb_value::Value;

async fn stage<H: HeapHost>(
    host: &H, found: Found<'_, '_, '_, H>, last: MatchIndex, _input: Value, _other: Pattern<'_>,
) {
    let _ = found.prepare(host, last, _other).await;
    //~^ ERROR E0061
}
