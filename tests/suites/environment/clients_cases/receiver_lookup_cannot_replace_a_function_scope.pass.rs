//@ check-pass
use jillclimb_environment::{FunctionBinding, FunctionScope, ScopeKind};
fn client(scope: FunctionScope, _lookup: FunctionBinding) -> ScopeKind {
    ScopeKind::Function(scope)
}
