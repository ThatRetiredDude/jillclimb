//@ check-pass
use jillclimb_locale_options::{Ready, Settings};
use jillclimb_heap::Strings;
use jillclimb_policy::{Budget, Host};
pub fn render<H: Host>(
    host: &H, budget: &mut Budget, strings: Strings, ready: Ready, settings: Settings
) { drop(ready.write(host, budget, strings, None)); }
