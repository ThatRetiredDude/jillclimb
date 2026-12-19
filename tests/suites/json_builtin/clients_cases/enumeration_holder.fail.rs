//@ check-fail
//@ diagnostic-span: 5..29
use jillclimb_json_work::Enumeration;
use jillclimb_value::ObjectId;
pub fn redirect(pending: &mut Enumeration, holder: ObjectId) {
    pending.holder = holder;
    //~^ ERROR E0616
}
