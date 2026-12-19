//@ check-fail
//@ diagnostic-span: 16..33
use jillclimb_environment::{FunctionBinding, FunctionScope, ScopeKind};
fn client(scope: FunctionScope, _lookup: FunctionBinding) -> ScopeKind {
    ScopeKind::Function(_lookup)
    //~^ ERROR E0308
}
