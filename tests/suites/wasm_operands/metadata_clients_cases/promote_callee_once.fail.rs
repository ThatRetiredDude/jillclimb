//@ check-fail
//@ diagnostic-span: 9..54
use jillclimb::{ExtensionHost, NativeCall};
pub fn select<J: ExtensionHost>(call: &mut NativeCall<'_, J>) {
    if let Ok(root) = call.prepare_callee() {
        let _ = root.commit(); let _ = root.commit();
        //~^ ERROR E0382
    }
}
