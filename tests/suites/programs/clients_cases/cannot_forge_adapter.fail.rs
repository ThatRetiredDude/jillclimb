//@ check-fail
//@ diagnostic-span: 1..21
use jillclimb_programs::{AdapterId, CodeId};

fn client(adapter: AdapterId) -> AdapterId {
    let _code: CodeId = adapter.code();
    AdapterId(_code)
    //~^ ERROR E0423
}
