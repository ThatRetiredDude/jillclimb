//@ check-pass
use jillclimb_heap::PrivateFunctions;

fn client(functions: PrivateFunctions) {
    let PrivateFunctions::Pair(mut pair) = functions else { return };
    let _ = pair.getter();
}
