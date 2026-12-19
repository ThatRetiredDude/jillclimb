//@ check-pass
use jillclimb_heap::{HeapHost, ObjectKind};
use jillclimb_promise_objects::{Functions, ReactionKind};

fn stage<H: HeapHost>(functions: &mut Functions<'_, H>) {
    let _ = functions.reaction(ReactionKind::UnwrapIterator { done: false });
}
