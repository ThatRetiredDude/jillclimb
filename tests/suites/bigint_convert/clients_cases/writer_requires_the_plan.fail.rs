//@ check-fail
//@ diagnostic-span: 23..33
use jillclimb_bigint_convert::Integral;
pub fn write(plan: Integral, out: &mut [u32]) {
    let _ = Integral::write(1.5, out, &mut || Ok::<_, ()>(()));
    //~^ ERROR E0308
}
