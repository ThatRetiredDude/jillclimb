//@ check-pass
use jillclimb_cursor::{FrameReturn, GeneratorCaller};
use jillclimb_value::{ObjectId, RealmId};

fn resume(owner: ObjectId, resumer: RealmId) -> FrameReturn {
    FrameReturn::Generator(GeneratorCaller { owner, resumer, destination: None })
}
