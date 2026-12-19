//@ check-fail
//@ diagnostic-span: 38..82
use willclimb::{Error, Host, ImportBuilder};
pub async fn instantiate<H: Host>(builder: ImportBuilder<'_, '_, H>) -> Result<(), Error> {
    let imports = builder.finish()?; imports.link().await?; imports.link().await?;
    //~^ ERROR E0382
    Ok(())
}
