//@ check-fail
//@ diagnostic-span: 29..83
use jillclimb_requests::DynamicRequest;
use jillclimb_programs::Referrer;
fn bind<'a>(source: Referrer<'a>, peer: Referrer<'a>) {
    let _ = DynamicRequest::retained((source.into_parts().0, peer.into_parts().1), &[]);
    //~^ ERROR E0308
}
