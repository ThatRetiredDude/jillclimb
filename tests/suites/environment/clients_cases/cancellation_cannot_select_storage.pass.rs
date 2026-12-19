//@ check-pass
use jillclimb_environment::{EnvironmentAccess, EnvironmentId, Environments};
use jillclimb_policy::{Budget, Cancellation};

fn client<T: EnvironmentAccess>(
    scopes: &mut Environments<T>,
    signal: &impl Cancellation,
    services: &T,
    budget: &mut Budget,
) {
    let _ = scopes.nest_checked(signal, budget, EnvironmentId::GLOBAL);
    let _ = services.environment_provider();
}
