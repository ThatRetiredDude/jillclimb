//@ check-fail
//@ diagnostic-span: 5..74
use jillclimb_frames::{Restored, Resuming};
use jillclimb_policy::{Cancellation, Fault};
use jillclimb_registers::WindowLayout;
use jillclimb_value::Value;
pub fn transfer<'a>(target: Resuming<'a>, host: &impl Cancellation, retired: usize,
    layout: WindowLayout, image: &[Value]) -> Result<Restored<'a>, Fault<core::convert::Infallible>> {
    let done = target.transfer(host, retired, layout, image)?;
    let _again = target.transfer(host, retired, layout, image)?; Ok(done)
    //~^ ERROR E0382
}
