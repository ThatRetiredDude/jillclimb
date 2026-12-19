//@ check-fail
//@ diagnostic-span: 67..80
use willclimb::{MemoryId, MirrorId};
pub fn address(native: MemoryId, _external: MirrorId) -> MemoryId { _external }
//~^ ERROR E0308
