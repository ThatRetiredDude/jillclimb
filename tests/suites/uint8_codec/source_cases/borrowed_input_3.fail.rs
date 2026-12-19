//@ check-fail
//@ diagnostic-span: 5..76
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_uint8_codec::Decode;
pub fn hex<H: Host>(host: &H, budget: &mut Budget) -> Result<(), Fault<H::Error>> {
    let mut input = [48u16; 2];
    let plan = Decode::Hex.measure(host, budget, &input, 1)?;
    let mut out = [0];
    plan.write(host, budget, &mut out)?; plan.write(host, budget, &mut out)
    //~^ ERROR E0382
}
