//@ check-pass
use willclimb::{Error, Host, ImportBuilder};
pub async fn instantiate<H: Host>(builder: ImportBuilder<'_, '_, H>) -> Result<(), Error> {
    let imports = builder.finish()?; imports.link().await?;
    Ok(())
}
