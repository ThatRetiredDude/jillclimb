//@ check-fail
//@ diagnostic-span: 9..82
use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_policy::Budget;
pub async fn write<H: BigIntHost>(store: &mut BigInts<H>, host: &H,
    budget: &mut Budget) {
    let _ = store.create(host, budget, 1, |_, dest, mut fuel| {
        let _ = fuel.release::<H::Error>(jillclimb_policy::live::MemoryBytes, 8);
        //~^ ERROR E0599
        dest[0] = 13;
        Ok(jillclimb_bigint::BigInt::new(false, dest).unwrap())
    }).await;
}
