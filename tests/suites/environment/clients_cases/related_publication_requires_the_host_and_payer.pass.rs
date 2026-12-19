//@ check-pass
use jillclimb_environment::{EnvironmentAccess, EnvironmentId, Environments};
use jillclimb_policy::{Budget, Cancellation};

fn client<T: EnvironmentAccess>(
    scopes: &mut Environments<T>,
    signal: &impl Cancellation,
    budget: &mut Budget,
) {
    let group = scopes.declarations(EnvironmentId::GLOBAL).unwrap();
    let _ = group.commit_with(signal, budget, |_| Ok(()));
}
