//@ check-fail
//@ diagnostic-span: 5..29
use jillclimb_heap::PrivateFunctions;

fn client(functions: PrivateFunctions) {
    let PrivateFunctions::Pair(mut pair) = functions else { return };
    pair.set = pair.getter();
    //~^ ERROR E0616
}
