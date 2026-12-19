//@ check-fail
//@ diagnostic-span: 5..19
use willclimb::{Error, Host, ImportBuilder};
pub async fn instantiate<H: Host>(builder: ImportBuilder<'_, '_, H>) -> Result<(), Error> {
    builder.link().await?;
    //~^ ERROR E0599
    Ok(())
}
