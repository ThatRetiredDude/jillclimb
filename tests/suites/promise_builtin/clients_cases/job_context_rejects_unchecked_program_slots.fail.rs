//@ check-fail
//@ diagnostic-span: 18..37
use jillclimb_jobs::JobContext;
use jillclimb_programs::ScriptOrModule;
pub fn issue(ctx: &mut JobContext, source: ScriptOrModule) {
    ctx.source = Some(source.code());
    //~^ ERROR E0308
}
