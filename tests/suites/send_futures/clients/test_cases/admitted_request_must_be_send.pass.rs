//@ check-pass
use std::future::ready;
use std::sync::Arc;

use jillclimb::{Budget, Host};

fn schedule<H: Host>(budget: &mut Budget, host: &H) {
    let _ = budget.host_call(host, || ready(Ok::<_, H::Error>(Arc::new(()))));
}
