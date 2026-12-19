//@ check-pass
use jillclimb_bigint::{Arithmetic, BigInt};
pub async fn divide() {
    let op = Arithmetic::Divide;
    let plan = op.plan(BigInt::ONE, BigInt::ONE).unwrap();
    let mut buffer = vec![0; plan.capacity()];
    let _ = plan.apply(&mut buffer, &mut || Ok::<_, ()>(())).await;
}
