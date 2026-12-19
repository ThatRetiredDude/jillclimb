//@ check-pass
use jillclimb_frames::Resuming;
pub fn inspect(target: Resuming<'_>) {
    let _ = target.budget().used(jillclimb_policy::Resource::MemoryBytes);
}
