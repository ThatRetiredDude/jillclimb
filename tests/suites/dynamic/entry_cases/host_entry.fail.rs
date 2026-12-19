//@ check-fail
//@ diagnostic-span: 16..30
use jillclimb::{bytecode, ImportHost, Program, Realm, Runtime};
pub fn run<H: Runtime + ImportHost>(
    realm: &Realm<'_, H>, root: &Program<Vec<u8>>, image: &bytecode::Program<Vec<u8>>,
) {
    drop(realm.execute(image));
    //~^ ERROR E0308
    drop(jillclimb::export_cache(root));
}
