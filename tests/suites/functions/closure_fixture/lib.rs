//! Real function headers for tests of closure publication and entry.
#![forbid(unsafe_code)]

use jillclimb::{CompileOptions, Policy, compile};
use jillclimb_bytecode::{FunctionId, FunctionKind};
use jillclimb_environment::EnvironmentId;
use jillclimb_functions::Closure;
use jillclimb_heap::Heap;
use jillclimb_heap_test_host::Local;
use jillclimb_host::{Local as Code, run};
use jillclimb_policy::Budget;
use jillclimb_programs::{CodeId, Programs};

// Anonymous expressions allow a caller to supply a computed name.
const SOURCE: &str = include_str!("lib_cases/source.js");

pub struct Script {
    pub programs: Programs<Code>,
    code: CodeId,
}

impl Script {
    /// # Panics
    /// The fixture must compile and fit the test's initial budget.
    pub fn new(budget: &mut Budget, heap: &mut Heap<Local>) -> Self {
        Self::from_source(budget, heap, SOURCE)
    }

    /// # Panics
    /// Expects valid source and room for the resulting image.
    pub fn from_source(budget: &mut Budget, heap: &mut Heap<Local>, source: &str) -> Self {
        let script = run(compile(
            &Code,
            source,
            CompileOptions::default(),
            &Policy::default(),
        ))
        .unwrap();
        let mut programs = Programs::new();
        let code = run(programs.retain(&Code, budget, &script)).unwrap();
        programs.link_heap(budget, heap).unwrap();
        Self { programs, code }
    }

    pub fn closure(&self, budget: &Budget, kind: FunctionKind) -> Closure<'_> {
        self.capture(budget, kind, EnvironmentId::GLOBAL, None)
    }

    /// # Panics
    /// The fixture must contain the requested kind and strictness.
    pub fn capture(
        &self,
        budget: &Budget,
        kind: FunctionKind,
        env: EnvironmentId,
        strict: Option<bool>,
    ) -> Closure<'_> {
        let script = self.programs.borrowed(self.code).unwrap();
        let function = (0..script.sections().functions)
            .map(FunctionId)
            .find(|id| {
                let f = script.function(*id).unwrap();
                f.kind == kind && strict.is_none_or(|strict| f.strict == strict)
            })
            .unwrap_or_else(|| panic!("missing function {kind:?}"));
        Closure::capture(&self.programs, budget, self.code, function, env).unwrap()
    }
}
