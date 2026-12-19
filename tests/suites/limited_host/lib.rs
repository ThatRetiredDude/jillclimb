//! Catchable JavaScript limits for integration tests that exercise exhaustion.
#![forbid(unsafe_code)]

use std::collections::TryReserveError;

use jillclimb::{BigIntHost, Host, JsonHost, JsonRecord, StackHost, StringCompilationHost};
use jillclimb_host::{ScriptGrant, implement_storage};

pub const GC: jillclimb::ExtensionId = jillclimb::ExtensionId::new(0);
const GRAMMAR_DEPTH: usize = 8192;
const CALL_DEPTH: usize = 1024;
const JSON_DEPTH: usize = 1024;

pub struct Limited;

impl Host for Limited {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        false
    }
}

impl jillclimb::ExtensionHost for Limited {
    async fn extension(
        request: jillclimb::HostDispatch<'_, Self>,
    ) -> Result<Option<jillclimb::HostResult<'_, Self>>, Self::Error> {
        let (_, service, _) = request.into_parts();
        Ok((service == GC).then_some(jillclimb::HostResult::CollectGarbage))
    }
}

impl StringCompilationHost for Limited {
    type Compilation = ScriptGrant;

    fn string_compilation(&self) -> &Self::Compilation {
        ScriptGrant::select(true)
    }

    fn compilation_depth_limit(&self) -> Option<usize> {
        Some(GRAMMAR_DEPTH)
    }
}

impl<C: Copy + Send> StackHost<C> for Limited {
    type Callers = Self;

    fn frame_provider(&self) -> &Self::Callers {
        self
    }

    fn call_limit(&self) -> Option<usize> {
        Some(CALL_DEPTH)
    }
}

impl BigIntHost for Limited {
    const MAX_RESULT_LIMBS: usize = 1 << 27;
    implement_storage!(BigIntBuffer, bigint_buffer, u32);
}

impl JsonHost for Limited {
    fn max_json_depth(&self) -> usize {
        JSON_DEPTH
    }

    implement_storage!(JsonBuffer, json_buffer, JsonRecord);
}

implement_storage!(Limited; scripts, callers, bigints, json);
