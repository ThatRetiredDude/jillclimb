//! Immutable string compilation permissions. The host chooses on each request.
#![forbid(unsafe_code)]

pub struct ScriptGrant(bool);

impl ScriptGrant {
    pub const fn select(allowed: bool) -> &'static Self {
        if allowed { &Self(true) } else { &Self(false) }
    }
}

impl jillclimb::StringCompilationPermission for ScriptGrant {
    fn granted(&self) -> bool {
        self.0
    }
}
