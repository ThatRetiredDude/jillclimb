//@ check-fail
//@ diagnostic-span: 60..74
use willclimb::Storage;
use willclimb_sections::Image;
pub fn inspect<H: Storage>(image: &mut Image<H>) { let _ = image.intern(); }
//~^ ERROR E0624
