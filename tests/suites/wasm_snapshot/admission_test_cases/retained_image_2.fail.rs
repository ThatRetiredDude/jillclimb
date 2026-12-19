//@ check-fail
//@ diagnostic-span: 5..86
use willclimb::{Host, Store, Module, Error};
pub async fn link<'a, H: Host>(store: &mut Store<'a,H>, module: &'a Module<H>,
                               _other: &'a Module<H>, _host: &H) -> Result<(),Error> {
    module.checked_image(_host).unwrap().catalog_id = _other.catalog_id(); let permit = store.admit(module)?;
    //~^ ERROR E0616
    permit.begin_instantiate(|_,_,_| None).await?;
    Ok(())
}
