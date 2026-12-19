//@ check-fail
//@ diagnostic-span: 13..49
use jillclimb_bigint::{Arithmetic, BigInt};
pub async fn divide() {
    let op = Arithmetic::Divide;
    let plan = op.plan(BigInt::ONE, BigInt::ONE).unwrap();
    let mut buffer = vec![0; plan.capacity()];
    let _ = op.apply(BigInt::ONE, BigInt::ZERO, &mut buffer, &mut || Ok::<_, ()>(())).await;
    //~^ ERROR E0599
}
