//@ check-fail
//@ diagnostic-span: 48..68
pub fn inspect(id: &mut willclimb::MirrorId) { id.owner = id.view(); }
//~^ ERROR E0616
