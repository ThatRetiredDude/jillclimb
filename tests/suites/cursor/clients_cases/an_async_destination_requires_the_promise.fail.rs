//@ check-fail
//@ diagnostic-span: 5..30
use jillclimb_cursor::AsyncCaller;
use jillclimb_value::ObjectId;

fn initial(promise: ObjectId) -> AsyncCaller {
    AsyncCaller { destination: None }
    //~^ ERROR E0063
}
