//@ check-fail
//@ diagnostic-span: 5..38
use jillclimb_table::{ModuleKey, Table};
use jillclimb_policy::{Budget, Fault};
use jillclimb_programs::{CodeId, ProgramHost, Programs};
pub async fn visit<H: ProgramHost, B: AsRef<[u8]> + Sync>(
    table: &mut Table<'_, H, B>, key: ModuleKey, code: CodeId,
    budget: &mut Budget, programs: &Programs<H>,
) -> Result<(), Fault<H::Error>> {
    table.node(key)?.identity = None;
    //~^ ERROR E0616
    let _ = table.reset_evaluation(budget, key);
    table.dependency(budget, key, code, programs, |_| None).await
}
