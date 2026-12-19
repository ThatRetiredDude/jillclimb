//@ check-fail
//@ diagnostic-span: 5..54
use jillclimb_buffers::{BufferHost, Buffers};
use jillclimb_policy::OwnedBudget;
use jillclimb_snapshot::{CompletedRestore, Decoder, Reader};
pub fn grant<H: BufferHost, R: Reader>(
    input: Decoder<'_, H, R>, buffers: Buffers<H>,
    payer: &mut OwnedBudget, _other: &mut OwnedBudget,
) -> Option<Buffers<H>> {
    let mut done: CompletedRestore<'_, H> = input.finish_restore(payer).ok()?;
    core::mem::swap(payer, _other); buffers.authorize_shared(&mut done, None).ok()
    //~^ ERROR E0499
}
