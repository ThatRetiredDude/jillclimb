//@ check-fail
//@ diagnostic-span: 9..38
use willclimb::{FuncAddr, Host, ImportResolution, Instance, Module, Store};
pub async fn link<'a, H: Host>(s: &mut Store<'a,H>, module: &'a Module<H>, _provider: Instance)
    -> Option<bool> {
    let mut cached: ImportResolution<'_> = None;
    s.instantiate(module, |store, _, name| {
        let local = store.grant_host_alias(FuncAddr(0), 1);
        let _ = name; cached = local;
        //~^ ERROR E0521
        local
    }).await.ok()?;
    Some(cached.is_some())
}
