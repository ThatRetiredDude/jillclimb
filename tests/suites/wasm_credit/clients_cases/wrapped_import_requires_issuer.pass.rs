//@ check-pass
use willclimb::{EqRef, Host, HostRef, ImportBuilder};
pub fn stage<H: Host>(builder: &mut ImportBuilder<'_, '_, H>, reference: HostRef<EqRef>) {
    let _ = builder.wrapped(reference);
}
