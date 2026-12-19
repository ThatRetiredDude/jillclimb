//@ check-fail
//@ diagnostic-span: 5..32
use jillclimb::{ExtensionHost, HostResult, IsolatedShared, SharedId};

fn attach<H:ExtensionHost>(buffer: IsolatedShared<'_,H>, key: SharedId) -> HostResult<'_,H> {
    HostResult::BindShared(key)
    //~^ ERROR E0308
}
