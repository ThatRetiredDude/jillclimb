//@ check-fail
//@ diagnostic-span: 23..34
use willclimb_task::{Error, Host, List};
pub fn borrow<H: Host>(list: &mut List<H, u8>) -> Result<&[u8], Error> {
    let data: &[u8] = list.read();
    //~^ ERROR E0308
    Ok(data)
}
