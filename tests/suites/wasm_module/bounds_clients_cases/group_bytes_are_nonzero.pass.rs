//@ check-pass
use willclimb::module::Type;
pub fn assign(row: &mut Type) {
    row.group_bytes = core::num::NonZeroU32::MIN;
}
