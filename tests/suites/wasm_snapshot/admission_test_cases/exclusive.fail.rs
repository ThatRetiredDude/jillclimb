//@ check-fail
//@ diagnostic-span: 5..65
use willclimb::{Host, Store, Module, Error};
pub async fn link<'a, H: Host>(store: &mut Store<'a,H>, module: &'a Module<H>,
                               _other: &'a Module<H>, _host: &H) -> Result<(),Error> {
    let permit = store.admit(module)?;
    store.instantiate(_other, |_,_,_| None).await?; permit.begin_instantiate(|_,_,_| None).await?;
    //~^ ERROR E0499
    Ok(())
}
