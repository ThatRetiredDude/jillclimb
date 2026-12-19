//@ check-fail
//@ diagnostic-span: 5..54
use willclimb::{Host, Store, Module, Error};
pub async fn link<'a, H: Host>(store: &mut Store<'a,H>, module: &'a Module<H>,
                               _other: &'a Module<H>, _host: &H) -> Result<(),Error> {
    let _ = module.fits_instance(_host); let permit = store.admit(module)?;
    //~^ ERROR E0599
    permit.begin_instantiate(|_,_,_| None).await?;
    Ok(())
}
