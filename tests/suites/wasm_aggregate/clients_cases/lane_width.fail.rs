//@ check-fail
//@ diagnostic-span: 9..60
use willclimb::module::Access;
pub fn lane(access: Access) {
    if let Access::LoadLane(lane) = access {
        let mut lane = lane; lane.width = access.natural();
        //~^ ERROR E0616
    }
}
