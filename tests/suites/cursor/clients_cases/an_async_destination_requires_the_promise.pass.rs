//@ check-pass
use jillclimb_cursor::AsyncCaller;
use jillclimb_value::ObjectId;

fn initial(promise: ObjectId) -> AsyncCaller {
    AsyncCaller { promise, destination: None }
}
