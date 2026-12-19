//@ check-fail
//@ diagnostic-span: 5..23
use jillclimb_environment::EnvironmentHost;
use jillclimb_policy::Host;

fn storage<T: EnvironmentHost>(_: &T) {}
fn services<T: Host>(_: &T) {}
fn client<T: EnvironmentHost>(provider: &T) {
    services(provider);
    //~^ ERROR E0277
}
