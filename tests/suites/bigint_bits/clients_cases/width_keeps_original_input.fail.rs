//@ check-fail
//@ diagnostic-span: 5..38
use jillclimb_bigint::BigInt;
use jillclimb_bigint_bits::Width;
pub async fn truncate(input: &mut [u32; 1]) {
    let plan = Width::Unsigned(3).plan(BigInt::new(false, input).unwrap());
    let mut buffer = vec![0; plan.capacity()];
    input[0] = 19; let _ = plan.apply(&mut buffer, &mut || Ok::<_, ()>(())).await;
    //~^ ERROR E0506
}
