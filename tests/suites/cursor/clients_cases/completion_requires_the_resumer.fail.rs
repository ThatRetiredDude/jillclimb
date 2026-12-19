//@ check-fail
//@ diagnostic-span: 28..52
use jillclimb_cursor::{FrameReturn, GeneratorCaller};
use jillclimb_value::{ObjectId, RealmId};

fn resume(owner: ObjectId, resumer: RealmId) -> FrameReturn {
    FrameReturn::Generator(GeneratorCaller { owner, destination: None })
    //~^ ERROR E0063
}
