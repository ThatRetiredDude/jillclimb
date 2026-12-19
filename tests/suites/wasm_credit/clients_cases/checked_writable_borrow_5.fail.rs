//@ check-fail
//@ diagnostic-span: 5..19
use willclimb_task::{Error, Host, List};
pub fn view<'a, H: Host>(
    list: &'a mut List<H, u8>,
    task: &'a willclimb_task::Task<'_, H>,
    _peer: &willclimb_task::Task<'a, H>,
) -> Result<&'a mut [u8], Error> {
    list.recover()
    //~^ ERROR E0599
}
