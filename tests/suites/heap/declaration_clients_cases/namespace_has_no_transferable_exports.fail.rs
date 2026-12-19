//@ check-fail
//@ diagnostic-span: 33..62
use jillclimb_heap::ObjectKind;
pub fn observe(program: u32) -> ObjectKind {
    ObjectKind::ModuleNamespace { program, exports: Some(1) }
    //~^ ERROR E0559
}
