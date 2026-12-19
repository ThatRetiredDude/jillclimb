//@ check-pass
use willclimb::Instance;
pub fn inspect(id: Instance, _other: Instance) -> usize {
    id.index()
}
