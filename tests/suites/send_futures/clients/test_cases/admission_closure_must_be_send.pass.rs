//@ check-pass
use std::future::ready;

use jillclimb::{Budget, Host};

fn schedule<H: Host>(budget: &mut Budget, host: &H) {
    let token = std::rc::Rc::new(());
    let _ = budget.host_call(host, || ready(Ok::<_, H::Error>(())));
    drop(token);
}
