//@ check-pass
use jillclimb_bigint_convert::Integral;
pub fn write(plan: Integral, out: &mut [u32]) {
    let _ = Integral::write(plan, out, &mut || Ok::<_, ()>(()));
}
