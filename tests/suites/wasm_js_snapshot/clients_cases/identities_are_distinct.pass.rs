//@ check-pass
use willclimb::{MemoryId, MirrorId};
pub fn address(native: MemoryId, _external: MirrorId) -> MemoryId { native }
