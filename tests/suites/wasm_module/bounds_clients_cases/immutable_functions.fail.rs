//@ check-fail
//@ diagnostic-span: 56..78
use willclimb::Storage;
use willclimb_sections::Image;
pub fn inspect<H: Storage>(image: &mut Image<H>) {
    if let Some(view) = image.checked_view() { let _ = view.funcs.first_mut(); }
    //~^ ERROR E0596
}
