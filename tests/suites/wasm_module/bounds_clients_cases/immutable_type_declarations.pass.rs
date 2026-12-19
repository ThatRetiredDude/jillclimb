//@ check-pass
use willclimb_sections::Interning;
pub fn inspect(rows: &mut Interning<'_>) { let _ = rows.view(); }
