//@ check-fail
//@ diagnostic-span: 13..58
use jillclimb_table::{ModuleKey, Table};
use jillclimb_policy::{Budget, Fault};
use jillclimb_programs::{CodeId, ProgramHost, Programs};
pub async fn visit<H: ProgramHost, B: AsRef<[u8]> + Sync>(
    table: &mut Table<'_, H, B>, key: ModuleKey, code: CodeId,
    budget: &mut Budget, programs: &Programs<H>,
) -> Result<(), Fault<H::Error>> {
    let _ = table.node(key)?.active;
    let _ = table.reset_evaluation(budget, key, programs);
    //~^ ERROR E0061
    table.dependency(budget, key, code, programs, |_| None).await
}
