//@ check-fail
//@ diagnostic-span: 5..38
use jillclimb_vm_call::AwaitReaction;
fn dispatch(first: AwaitReaction, second: AwaitReaction) -> AwaitReaction {
    let delivery = second.into_parts();
    let _ = delivery;
    return AwaitReaction { delivery };
    //~^ ERROR E0451
}
