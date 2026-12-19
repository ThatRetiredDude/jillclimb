//@ check-fail
//@ diagnostic-span: 13..77
use jillclimb_gc::Gc;
use jillclimb_policy::Budget;
use jillclimb_programs::{CodeId, ProgramHost, Programs};

fn collect<H: ProgramHost>(
    programs: &mut Programs<H>,
    budget: &mut Budget,
    gc: &mut Gc<'_>,
    code: CodeId,
) {
    if let Ok(source) = programs.referrer(budget, code) {
        let (id, image) = source.into_parts();
        let _ = image.options();
        let trace = programs.gc_roots(gc);
        if let Ok(loan) = trace {
            let _ = programs.gc_roots(gc); let _ = loan.compact(gc, budget);
            //~^ ERROR E0499
        }
        let _ = id;
    }
}
