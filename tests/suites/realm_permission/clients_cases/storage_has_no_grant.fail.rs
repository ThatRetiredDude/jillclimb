//@ check-fail
//@ diagnostic-span: 13..37
use jillclimb_environment::{EnvironmentAccess, EnvironmentHost, EnvironmentId, Environments};
use jillclimb_policy::{Budget, Host};
use jillclimb_realm_permission::SecondaryRealmHost;
use jillclimb_snapshot::{Decoder, Reader};
pub async fn restore<H: Host + EnvironmentAccess<EnvironmentError = H::Error>, R: Reader>(
    host: &H, budget: &mut Budget, input: &mut Decoder<'_, H, R>
) {
    if let Ok(mut env) = Environments::<H>::read_snapshot(host, budget, input, |_| false, |_| false).await {
        let _ = env.nest_checked(host, budget, EnvironmentId::GLOBAL);
    }
}
pub fn realms<H: EnvironmentHost, P: SecondaryRealmHost>(_host: &H, provider: &P) {
    let _ = _host.secondary_realms();
    //~^ ERROR E0599
}
