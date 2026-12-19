//@ check-fail
//@ diagnostic-span: 17..35
use willclimb::MirrorTransfer;
pub fn refresh(transfer: MirrorTransfer<'_>) {
    if let MirrorTransfer::Refresh { source, .. } | MirrorTransfer::Extend { suffix: source, .. } = transfer {
        let _ = source.first_mut();
        //~^ ERROR E0596
    }
}
