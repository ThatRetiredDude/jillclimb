//@ check-pass
use jillclimb_heap::ObjectKind;
pub fn observe(program: u32) -> ObjectKind {
    ObjectKind::ModuleNamespace { program }
}
