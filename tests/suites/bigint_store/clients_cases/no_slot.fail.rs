//@ check-fail
//@ diagnostic-span: 5..30
use jillclimb_value::BigIntId;
pub fn copy(id: BigIntId) -> BigIntId {
    BigIntId::new(id.index())
    //~^ ERROR E0599
}
