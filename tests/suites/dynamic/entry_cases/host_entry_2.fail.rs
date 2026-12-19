//@ check-fail
//@ diagnostic-span: 21..40
use jillclimb::{bytecode, ImportHost, Program, Realm, Runtime};
pub fn run<H: Runtime + ImportHost>(
    realm: &Realm<'_, H>, root: &Program<Vec<u8>>, image: &bytecode::Program<Vec<u8>>,
) {
    drop(realm.execute(root));
    drop(jillclimb::export_cache(image));
    //~^ ERROR E0308
}
