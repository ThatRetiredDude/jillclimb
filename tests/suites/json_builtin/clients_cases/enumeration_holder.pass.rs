//@ check-pass
use jillclimb_json_work::Enumeration;
use jillclimb_value::ObjectId;
pub fn redirect(pending: &mut Enumeration, holder: ObjectId) {
    let _ = (pending, holder);
}
