//@ check-fail
//@ diagnostic-span: 60..94
use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_bytecode::NumericOp;
use jillclimb_policy::Budget;
use jillclimb_value::BigIntId;
pub fn apply<H: BigIntHost>(host: &H, budget: &mut Budget, store: &mut BigInts<H>, n: BigIntId) {
    drop(jillclimb_bigint_ops::binary(host, budget, store, jillclimb_bytecode::BinaryOp::Less, n, n));
    //~^ ERROR E0308
}
