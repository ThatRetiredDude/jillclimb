//@ check-fail
//@ diagnostic-span: 31..39
use jillclimb_heap::{HostCallable, ObjectKind};
use jillclimb_extension::ExtensionId;
fn record(id: ExtensionId) -> ObjectKind {
    ObjectKind::host_function(Some(id))
    //~^ ERROR E0308
}
