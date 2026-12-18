//! Check cancellation at the final host release of a dynamic import graph.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use jillclimb::{
    CompileOptions, DynamicRequest, ExecutionError, ExtensionHost, Fault, Goal, Host, ModuleKey,
    ModuleLoader, ModuleRequest, ModuleResolution, ModuleSlot, Policy, Realm, compile,
};
use jillclimb_host::{Local, run};

#[derive(Default)]
struct Services {
    cancel: AtomicBool,
}

impl Host for Services {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        self.cancel.load(Relaxed)
    }
}

impl ExtensionHost for Services {}
impl jillclimb::ImportHost for Services {
    type Imports = jillclimb_host::AllowImports;

    fn imports(&self) -> &Self::Imports {
        &jillclimb_host::AllowImports
    }
}

jillclimb_host::implement_storage!(Services; imports);

struct Loader<'a>(&'a Services);

impl<'a> ModuleLoader for Loader<'a> {
    type Error = TryReserveError;
    type ModuleBuffer = Scratch<'a>;

    async fn module_buffer(&self, count: usize) -> Result<Scratch<'a>, Self::Error> {
        Ok(Scratch {
            slots: jillclimb_host::storage(count)?,
            cancel: &self.0.cancel,
        })
    }

    async fn resolve_dynamic(
        &self,
        request: DynamicRequest<'_>,
    ) -> Result<ModuleResolution, Self::Error> {
        assert!(
            request
                .specifier()
                .iter()
                .copied()
                .eq("root".encode_utf16())
        );
        Ok(ModuleResolution::Module(ModuleKey(0)))
    }

    async fn resolve(
        &self,
        key: ModuleKey,
        request: ModuleRequest<'_>,
    ) -> Result<ModuleResolution, Self::Error> {
        assert_eq!(key, ModuleKey(0));
        assert_eq!(request.attributes(), 0);
        assert!(request.specifier().unwrap().eq("leaf".encode_utf16()));
        Ok(ModuleResolution::Module(ModuleKey(1)))
    }
}

struct Scratch<'a> {
    slots: Vec<ModuleSlot>,
    cancel: &'a AtomicBool,
}

impl AsRef<[ModuleSlot]> for Scratch<'_> {
    fn as_ref(&self) -> &[ModuleSlot] {
        &self.slots
    }
}

impl AsMut<[ModuleSlot]> for Scratch<'_> {
    fn as_mut(&mut self) -> &mut [ModuleSlot] {
        &mut self.slots
    }
}

impl Drop for Scratch<'_> {
    fn drop(&mut self) {
        self.cancel.store(true, Relaxed);
    }
}

/// Releasing module storage can signal cancellation on success, suspension,
/// a guest throw or a link failure. No path can deliver or resume the import.
#[test]
fn cancelled_release_retires_the_instance() {
    let host = Services::default();
    let loader = Loader(&host);
    let code = |goal, s: &str| {
        run(compile(
            &Local,
            s,
            CompileOptions {
                goal,
                strict: false,
            },
            &Policy::default(),
        ))
        .unwrap()
    };
    let enqueue = code(
        Goal::Script,
        include_str!("cases/cancelled_release_retires_the_instance.js"),
    );
    for root in [
        include_str!("cases/cancelled_release_retires_the_instance_2.js"),
        include_str!("cases/cancelled_release_retires_the_instance_3.js"),
        include_str!("cases/cancelled_release_retires_the_instance_4.js"),
        include_str!("cases/cancelled_release_retires_the_instance_5.js"),
    ] {
        let registry = [
            code(Goal::Module, root),
            code(
                Goal::Module,
                include_str!("cases/cancelled_release_retires_the_instance_6.js"),
            ),
        ];
        for policy in [Policy::default(), Policy::permissive()] {
            let realm = Realm::new(&host, &policy);
            run(realm.execute(&enqueue)).unwrap();
            assert!(matches!(
                run(realm.run_next_module_job(&registry, &loader)),
                Err(ExecutionError::Fault(Fault::Cancelled))
            ));
            assert!(host.cancel.swap(false, Relaxed));
            assert!(matches!(
                run(realm.run_next_job()),
                Err(ExecutionError::Fault(Fault::InvalidState))
            ));
        }
    }
}
