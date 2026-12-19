//@ check-pass
use jillclimb_heap::HeapHost;
use jillclimb_intl_render::Staged;
pub fn finish<H: HeapHost>(result: Staged<'_, H>) { let _ = result.publish(); }
