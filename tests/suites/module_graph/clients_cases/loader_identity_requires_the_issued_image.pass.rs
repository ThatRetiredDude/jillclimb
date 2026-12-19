//@ check-pass
use jillclimb_requests::DynamicRequest;
use jillclimb_programs::Referrer;
fn bind<'a>(source: Referrer<'a>, peer: Referrer<'a>) {
    let _ = DynamicRequest::retained(source, &[]);
}
