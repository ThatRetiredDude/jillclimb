//@ check-pass
use jillclimb_programs::{AdapterId, CodeId};

fn client(adapter: AdapterId) -> AdapterId {
    let _code: CodeId = adapter.code();
    adapter
}
