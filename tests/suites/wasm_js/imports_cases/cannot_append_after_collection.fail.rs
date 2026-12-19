//@ check-fail
//@ diagnostic-span: 38..129
use willclimb::{Error, Host, ImportBuilder};
pub async fn instantiate<H: Host>(builder: ImportBuilder<'_, '_, H>) -> Result<(), Error> {
    let imports = builder.finish()?; let mut builder = builder; builder.immutable(willclimb::HostValue::I32(0))?; imports.link().await?;
    //~^ ERROR E0382
    Ok(())
}
