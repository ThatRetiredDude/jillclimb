//@ check-pass
use jillclimb_heap::AwaitHandler;
use jillclimb_jobs::Callbacks;
use jillclimb_value::ObjectId;

fn handler(peer: ObjectId, output: Option<Callbacks>) -> AwaitHandler {
    AwaitHandler::Fulfill { reject: peer, output }
}
