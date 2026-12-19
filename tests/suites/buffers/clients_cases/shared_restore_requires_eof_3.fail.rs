//@ check-fail
//@ diagnostic-span: 5..101
use jillclimb_buffers::{BufferHost, Buffers};
use jillclimb_policy::OwnedBudget;
use jillclimb_snapshot::{CompletedRestore, Decoder, Reader};
pub fn grant<H: BufferHost, R: Reader>(
    input: Decoder<'_, H, R>, buffers: Buffers<H>,
    payer: &mut OwnedBudget, _other: &mut OwnedBudget,
) -> Option<Buffers<H>> {
    let mut done: CompletedRestore<'_, H> = input.finish_restore(payer).ok()?;
    done.receiver().1.release::<()>(jillclimb_policy::live::MemoryBytes, 1).ok()?; buffers.authorize_shared(&mut done, None).ok()
    //~^ ERROR E0596
}
