//@ check-fail
//@ diagnostic-span: 10..24
use jillclimb_locale_options::{Ready, Settings};
use jillclimb_heap::Strings;
use jillclimb_policy::{Budget, Host};
pub fn render<H: Host>(
    host: &H, budget: &mut Budget, strings: Strings, ready: Ready, settings: Settings
) { drop(settings.write(host, budget, strings, None)); }
//~^ ERROR E0599
