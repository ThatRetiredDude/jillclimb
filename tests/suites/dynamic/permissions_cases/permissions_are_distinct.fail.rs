//@ check-fail
//@ diagnostic-span: 5..27
use jillclimb_compile_permission::{
    NoStringCompilation, StringCompilationHost, StringCompilationPermission
};
use jillclimb_realm_permission::NoSecondaryRealms;
pub struct Access<P>(P);
impl<P: StringCompilationPermission> StringCompilationHost for Access<P> {
    type Compilation = P;
    fn string_compilation(&self) -> &P { &self.0 }
}
pub fn check(storage: &impl StringCompilationHost) {
    let _ = storage.string_compilation();
}
pub fn select(grant: NoStringCompilation, _other: NoSecondaryRealms) {
    check(&Access(_other));
    //~^ ERROR E0277
}
