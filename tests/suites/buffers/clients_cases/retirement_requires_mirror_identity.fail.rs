//@ check-fail
//@ diagnostic-span: 17..42
use jillclimb_buffers::{BufferId, MemoryId, MirrorId, ObsoleteMirror};
pub fn retired(key: ObsoleteMirror<'_>, memory: MemoryId, _id: BufferId, _view: MirrorId) -> bool {
    key.matches(Some(memory), _id.index())
    //~^ ERROR E0308
}
