//@ check-pass
use jillclimb_environment::EnvironmentHost;
use jillclimb_policy::Host;

fn storage<T: EnvironmentHost>(_: &T) {}
fn services<T: Host>(_: &T) {}
fn client<T: EnvironmentHost>(provider: &T) {
    storage(provider);
}
