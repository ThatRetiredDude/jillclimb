//@ check-fail
//@ diagnostic-span: 9..54
use jillclimb_module_state::{ModuleStateHost, Modules};
use jillclimb_policy::Budget;
pub fn scan<H: ModuleStateHost>(host: &H, budget: &mut Budget, modules: &mut Modules<H>) {
    let mut scan = modules.scan();
    if let Ok(Some(active)) = scan.next(host, budget) {
        let _ = scan.next(host, budget); drop(active);
        //~^ ERROR E0499
    }
}
