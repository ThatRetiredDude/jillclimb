//@ check-fail
//@ diagnostic-span: 5..59
use jillclimb_extension_charged_bytes::CustomSections;
pub fn inspect<H: willclimb::Host>(sections: CustomSections<'_, '_, '_, H>) {
    let _ = sections.count(); let _ = sections.section(0);
    //~^ ERROR E0382
}
