//@ check-pass
use jillclimb_heap::{HostCallable, ObjectKind};
use jillclimb_extension::ExtensionId;
fn record(id: ExtensionId) -> ObjectKind {
    ObjectKind::host_function(HostCallable::Function)
}
