//@ check-fail
//@ diagnostic-span: 9..71
use jillclimb_requests::{ModuleLoader, Traversal};
use jillclimb_table::{ModuleKey, Table};
use jillclimb_policy::Reservation;
use jillclimb_programs::{ProgramHost, Programs};

async fn resume<'t, 'm, H, B, L>(
    root: ModuleKey, loader: &L, programs: &Programs<H>,
    table: &mut Table<'t, H, B>, peer: &mut Table<'t, H, B>,
    memory: &mut Reservation<'m>, other: &mut Reservation<'m>,
) where H: ProgramHost, B: AsRef<[u8]>, L: ModuleLoader<Error = H::Error> {
    if let Ok(mut walk) = Traversal::new(root, table, memory, loader) {
        let _ = walk.resolve_next().await;
        let _ = walk.check_cached(programs, |_, _, _| Ok(None)).await;
        //~^ ERROR E0599
        core::mem::swap(table, peer);
        core::mem::swap(memory, other);
    }
}
