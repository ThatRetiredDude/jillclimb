//! One typed migration per adjacent pair of writers. The chain is shared
//! by every record in a stream; no intermediate format needs a buffer.
#![no_std]

/// Make a version bump without its corresponding migration a build error.
/// Step zero upgrades the oldest writer, the last step produces current data.
#[macro_export]
macro_rules! chain {
    ($oldest:expr, $current:expr, $steps:expr $(,)?) => {
        $crate::Chain::new::<{ ($current - $oldest) as usize }>($oldest, &$steps)
    };
}

pub struct Chain<Step: 'static> {
    oldest: u32,
    steps: &'static [Step],
}

impl<Step> Chain<Step> {
    #[doc(hidden)]
    pub const fn new<const N: usize>(oldest: u32, steps: &'static [Step; N]) -> Self {
        Self { oldest, steps }
    }

    /// The current writer needs no steps. Both ends of the supported
    /// interval are checked before any version-dependent fields are read.
    pub fn from(&self, version: u32) -> Option<&'static [Step]> {
        let start = usize::try_from(version.checked_sub(self.oldest)?).ok()?;
        self.steps.get(start..)
    }
}
