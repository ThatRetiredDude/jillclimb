//@ check-fail
//@ diagnostic-span: 5..66
use jillclimb_vm_call::AwaitReaction;
fn dispatch(first: AwaitReaction, second: AwaitReaction) -> AwaitReaction {
    let (_, sent) = second.into_parts();
    let _ = sent;
    return AwaitReaction { handler: first.into_parts().0, sent };
    //~^ ERROR E0451
}
