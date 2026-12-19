//@ check-fail
//@ diagnostic-span: 19..49
use jillclimb_heap::AwaitHandler;
use jillclimb_jobs::Callbacks;
use jillclimb_value::ObjectId;

fn handler(peer: ObjectId, output: Option<Callbacks>) -> AwaitHandler {
    AwaitHandler::Reject { owner: peer, output }
    //~^ ERROR E0559
}
