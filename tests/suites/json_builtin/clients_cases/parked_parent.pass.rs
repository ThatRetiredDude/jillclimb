//@ check-pass
use jillclimb_json_work::{Edit, Parked, Visit};
pub fn copy(visit: Visit, parked: Parked) -> Edit {
    let _ = (visit, parked);
    Edit::Visit(visit)
}
