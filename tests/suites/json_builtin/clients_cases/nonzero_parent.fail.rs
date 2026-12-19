//@ check-fail
//@ diagnostic-span: 5..43
use jillclimb_json_work::Visit;
pub fn parent(visit: &mut Visit) {
    let _: Option<usize> = visit.parent();
    //~^ ERROR E0308
}
