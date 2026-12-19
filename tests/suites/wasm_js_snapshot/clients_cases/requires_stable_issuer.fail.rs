//@ check-fail
//@ diagnostic-span: 33..51
use willclimb::module::Retentions;
static IDS: Retentions = Retentions::new();
pub const ISSUER: &Retentions = &Retentions::new();
//~^ ERROR E0492
