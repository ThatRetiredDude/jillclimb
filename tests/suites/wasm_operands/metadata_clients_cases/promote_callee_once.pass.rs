//@ check-pass
use jillclimb::{ExtensionHost, NativeCall};
pub fn select<J: ExtensionHost>(call: &mut NativeCall<'_, J>) {
    if let Ok(root) = call.prepare_callee() {
        let _ = root.commit();
    }
}
