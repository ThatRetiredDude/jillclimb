//@ check-pass
use willclimb::module::Access;
pub fn lane(access: Access) {
    if let Access::LoadLane(lane) = access {
        let _ = Access::StoreLane(lane);
    }
}
