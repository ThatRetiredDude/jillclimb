//@ check-pass
use jillclimb_lower_core::{Emitter, Pass, Postorder, Slot, Task};
use jillclimb_policy::Budget;
use jillclimb_syntax::Node;

pub async fn size<W: Emitter, F: Slot<Task>>(
    src: &str, host: &W::Host, budget: &mut Budget, nodes: &mut [Node], frames: &mut [F],
) {
    let Ok(tree) = Postorder::read(host, budget, src.into(), Default::default(), nodes).await
        else { return };
    let _ = Pass::<W, F>::new(host, budget, tree, frames, None);
}
