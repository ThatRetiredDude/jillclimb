//@ check-pass
use jillclimb_heap::HeapHost;
use jillclimb_regexp_instance::{LastIndex, MatchIndex};
use jillclimb_regexp_result::Found;

pub async fn stage<H: HeapHost>(
    host: &H,
    found: Found<'_, '_, '_, H>,
    _held: MatchIndex,
    _read: LastIndex,
) {
    let _ = found.prepare(host, _held).await;
}
