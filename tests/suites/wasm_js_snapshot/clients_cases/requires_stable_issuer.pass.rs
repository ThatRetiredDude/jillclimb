//@ check-pass
use willclimb::module::Retentions;
static IDS: Retentions = Retentions::new();
pub const ISSUER: &Retentions = &IDS;
