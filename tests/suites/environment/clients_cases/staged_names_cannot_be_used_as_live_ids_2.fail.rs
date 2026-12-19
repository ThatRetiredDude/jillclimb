//@ check-fail
//@ diagnostic-span: 17..40
use jillclimb_environment::{BindingKind, EnvironmentAccess, EnvironmentId, Environments};
use jillclimb_policy::{Budget, Cancellation};
use jillclimb_value::StringId;

fn client<T: EnvironmentAccess>(
    env: &mut Environments<T>,
    scope: EnvironmentId,
    name: StringId,
    signal: &impl Cancellation,
    budget: &mut Budget,
) {
    let mut group = env.declarations(scope).unwrap();
    let _staged = group.create(signal, budget, name, BindingKind::Mutable, None).unwrap().unwrap();
    let _private = group.private(signal, budget, name).unwrap().unwrap();
    group.commit(signal, budget).unwrap();
    let binding = env.own(signal, budget, scope, name).unwrap().unwrap();
    let key = env.resolve_private(signal, budget, scope, name).unwrap().unwrap();
    let _ = env.get(binding);
    let _ = env.check_private(_private);
    //~^ ERROR E0308
}
