//@ check-pass
use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_bytecode::NumericOp;
use jillclimb_policy::Budget;
use jillclimb_value::BigIntId;
pub fn apply<H: BigIntHost>(host: &H, budget: &mut Budget, store: &mut BigInts<H>, n: BigIntId) {
    drop(jillclimb_bigint_ops::binary(host, budget, store, NumericOp::Subtract, n, n));
}
