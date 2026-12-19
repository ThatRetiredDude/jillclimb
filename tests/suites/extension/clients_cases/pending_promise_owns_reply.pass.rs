//@ check-pass
use jillclimb_extension::{ExtensionHost, Forwarded, HostCall, PromiseKeys};

pub async fn defer<'a, H: ExtensionHost>(
    call: HostCall<'a, H>,
    keep: bool,
) -> Option<(Forwarded<'a>, Option<PromiseKeys>)> {
    let pending = call.pending_promise().await.ok()?;
    if !keep {
        return Some((pending.abandon(), None));
    }
    let (reply, keys) = pending.persist().ok()?;
    let _ = (keys.resolve(), keys.reject());
    Some((reply, Some(keys)))
}
