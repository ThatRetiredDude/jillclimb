//@ check-fail
//@ diagnostic-span: 5..55
use willclimb_task::{Error, Host, List};
pub fn view<'a, H: Host>(
    list: &'a mut List<H, u8>,
    task: &'a willclimb_task::Task<'_, H>,
    _peer: &willclimb_task::Task<'a, H>,
) -> Result<&'a mut [u8], Error> {
    let slice: &mut [u8] = list.write(task); Ok(slice)
    //~^ ERROR E0308
}
