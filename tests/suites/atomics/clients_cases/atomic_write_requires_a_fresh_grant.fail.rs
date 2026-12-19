//@ check-fail
//@ diagnostic-span: 9..29
use jillclimb_buffers::{BufferHost, BufferId, Buffers};

pub fn write<H: BufferHost>(host: &H, buffers: &mut Buffers<H>, id: BufferId) {
    let mut saved = None;
    let _ = buffers.with_atomic_destination(host, id, 0..8, |target| {
        saved = Some(target);
        //~^ ERROR E0521
        Ok(())
    });
    drop(saved);
}
