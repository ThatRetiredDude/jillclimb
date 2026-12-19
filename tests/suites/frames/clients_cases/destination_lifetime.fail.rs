//@ check-fail
//@ diagnostic-span: 9..60
use jillclimb_frames::{Stack, StackHost};
use jillclimb_policy::Fault;
use jillclimb_registers::WindowLayout;
use jillclimb_value::Value;
pub async fn resume<H: StackHost<usize>>(stack: &mut Stack<'_, H, usize>, host: &H,
    layout: WindowLayout, image: &[Value]) -> Result<(), Fault<H::StackError>> {
    let mut previous = None;
    stack.resume(host, 0, layout, |target| {
        let done = target.transfer(host, 0, layout, image).map_err(Fault::widen)?;
        previous = Some(done); Ok(previous.take().unwrap())
        //~^ ERROR E0521
    }).await?;
    let _ = previous;
    Ok(())
}
