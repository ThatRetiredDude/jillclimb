//@ check-fail
//@ diagnostic-span: 18..94
use willclimb::{Host, Store, Module, Error};
pub async fn link<'a, H: Host>(store: &mut Store<'a,H>, module: &'a Module<H>,
                               _other: &'a Module<H>, _host: &H) -> Result<(),Error> {
    let permit = willclimb::Admission { store, module: module.checked_image(_host).unwrap() };
    //~^ ERROR E0451
    permit.begin_instantiate(|_,_,_| None).await?;
    Ok(())
}
