//@ check-fail
//@ diagnostic-span: 5..60
use willclimb::{Host, Store, Module, Error};
pub async fn link<'a, H: Host>(store: &mut Store<'a,H>, module: &'a Module<H>,
                               _other: &'a Module<H>, _host: &H) -> Result<(),Error> {
    store.compare_scalar_imports(0, &mut None)?; let permit = store.admit(module)?;
    //~^ ERROR E0624
    permit.begin_instantiate(|_,_,_| None).await?;
    Ok(())
}
