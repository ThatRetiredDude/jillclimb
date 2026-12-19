//@ check-pass
use jillclimb::{ExtensionHost, HostResult, IsolatedShared, SharedId};

fn attach<H:ExtensionHost>(buffer: IsolatedShared<'_,H>, key: SharedId) -> HostResult<'_,H> {
    HostResult::BindShared(buffer.bind(key))
}
