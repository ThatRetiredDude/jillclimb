//@ check-pass
use jillclimb_buffers::{BufferId, MemoryId, MirrorId, ObsoleteMirror};
pub fn retired(key: ObsoleteMirror<'_>, memory: MemoryId, _id: BufferId, _view: MirrorId) -> bool {
    key.matches(Some(memory), _view)
}
