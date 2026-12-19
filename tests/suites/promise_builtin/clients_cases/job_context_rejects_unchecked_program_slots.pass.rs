//@ check-pass
use jillclimb_jobs::JobContext;
use jillclimb_programs::ScriptOrModule;
pub fn issue(ctx: &mut JobContext, source: ScriptOrModule) {
    ctx.source = Some(source);
}
