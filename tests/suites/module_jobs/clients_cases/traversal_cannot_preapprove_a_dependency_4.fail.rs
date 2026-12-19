//@ check-fail
//@ diagnostic-span: 5..42
use jillclimb_table::{ModuleKey, Table};
use jillclimb_policy::{Budget, Fault};
use jillclimb_programs::{CodeId, ProgramHost, Programs};
pub async fn visit<H: ProgramHost, B: AsRef<[u8]> + Sync>(
    table: &mut Table<'_, H, B>, key: ModuleKey, code: CodeId,
    budget: &mut Budget, programs: &Programs<H>,
) -> Result<(), Fault<H::Error>> {
    table.node(key)?.cached = Some(code);
    //~^ ERROR E0594
    let _ = table.reset_evaluation(budget, key);
    table.dependency(budget, key, code, programs, |_| None).await
}
