//@ check-fail
//@ diagnostic-span: 5..24
use jillclimb_json_work::{Edit, Parked, Visit};
pub fn copy(visit: Visit, parked: Parked) -> Edit {
    let _ = (visit, parked);
    Edit::Visit(parked)
    //~^ ERROR E0308
}
