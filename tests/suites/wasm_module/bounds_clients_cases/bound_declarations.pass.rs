//@ check-pass
use willclimb::Storage;
use willclimb_sections::Image;
pub fn inspect<H: Storage>(image: &mut Image<H>) { let _ = image.checked_view(); }
