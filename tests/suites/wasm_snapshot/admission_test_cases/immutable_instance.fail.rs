//@ check-fail
//@ diagnostic-span: 5..57
use willclimb::Instance;
pub fn inspect(id: Instance, _other: Instance) -> usize {
    let mut id = id; id.store = _other.store; id.index()
    //~^ ERROR E0616
    //~| ERROR E0616
}
