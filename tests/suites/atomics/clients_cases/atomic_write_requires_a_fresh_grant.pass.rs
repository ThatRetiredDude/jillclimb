//@ check-pass
use jillclimb_buffers::{BufferHost, BufferId, Buffers};

pub fn write<H: BufferHost>(host: &H, buffers: &mut Buffers<H>, id: BufferId) {
    let mut saved = None;
    let _ = buffers.with_atomic_destination(host, id, 0..8, |target| {
        saved = Some(());
        Ok(())
    });
    drop(saved);
}
