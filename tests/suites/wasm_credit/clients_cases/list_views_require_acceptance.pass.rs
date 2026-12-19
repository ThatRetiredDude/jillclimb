//@ check-pass
use willclimb_task::{Error, Host, List};
pub fn borrow<H: Host>(list: &mut List<H, u8>) -> Result<&[u8], Error> {
    let data: &[u8] = list.read()?;
    Ok(data)
}
