//@ check-fail
//@ diagnostic-span: 5..59
use willclimb::Instance;
pub fn inspect(id: Instance, _other: Instance) -> usize {
    let mut id = id; id.index = _other.index(); id.index()
    //~^ ERROR E0616
}
