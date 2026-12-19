//@ check-fail
//@ diagnostic-span: 13..49
use jillclimb_bytecode::{Builder, CodeHost};
use jillclimb_policy::Budget;
pub fn classes<H: CodeHost>(
    host: &H, other: &mut Budget, builder: &mut Builder<H, &mut [u8]>,
) {
    let _ = builder.migrate_classes(host, other);
    //~^ ERROR E0599
}
