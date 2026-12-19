//@ check-fail
//@ diagnostic-span: 5..28
use willclimb_task::{Error, Host, List};
pub fn borrow<H: Host>(list: &mut List<H, u8>) -> Result<&[u8], Error> {
    list.len = 0; let data: &[u8] = list.read()?;
    //~^ ERROR E0616
    Ok(data)
}
