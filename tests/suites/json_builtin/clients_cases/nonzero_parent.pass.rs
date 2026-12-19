//@ check-pass
use jillclimb_json_work::Visit;
pub fn parent(visit: &mut Visit) {
    let _ = visit.parent();
}
