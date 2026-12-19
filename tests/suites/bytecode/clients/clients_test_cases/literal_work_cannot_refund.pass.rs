//@ check-pass
use jillclimb_bytecode::{Builder, CodeHost};
use jillclimb_policy::Budget;
pub fn encode<H: CodeHost>(builder: &mut Builder<H>, host: &H, payer: &mut Budget) {
    let _ = builder.limbs(host, payer, 1, |bytes, mut work| {
        work.step().map_err(jillclimb_policy::Stop::fault)?;
        bytes.copy_from_slice(&13u32.to_le_bytes());
        Ok(1)
    });
}
