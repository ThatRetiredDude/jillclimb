//@ check-fail
//@ diagnostic-span: 5..14
use willclimb::{Error, Host, ImportGrant, Instance, Store};
pub fn lookup<H: Host>(store: &Store<'_, H>, instance: Instance) -> Result<Option<ImportGrant<'static>>, Error> {
    let grant = store.grant_export(instance, "f");
    Ok(grant)
    //~^ ERROR E0308
}
