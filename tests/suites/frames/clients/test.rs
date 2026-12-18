//! Check call admission boundaries from an external Rust client.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A caller cannot use job dispatch to enter an arbitrary guest activation.
#[test]
fn dispatch_requires_job_context() {
    check(
        "use jillclimb::Activation;
         use jillclimb_frames::{JobFrame, Stack, StackHost};
         pub async fn dispatch<H: StackHost<Activation>>(
             host: &H,
             stack: &mut Stack<'_, H, Activation>,
             job: <Activation as JobFrame>::JobContext,
             _guest: Activation,
         ) {
             let _ = stack.push_job(host, job).await;
         }",
        "push_job(host, job)",
        "push_job(host, _guest)",
        "E0308",
    );
}

/// A recorded realm and referrer do not prove that a call fits.
#[test]
fn metadata_cannot_admit_a_job() {
    check(
        "use jillclimb::Activation;
         use jillclimb_frames::JobFrame;
         pub fn dispatch(
             admitted: <Activation as JobFrame>::JobContext,
             _recorded: jillclimb_jobs::JobContext,
         ) -> Activation {
             Activation::job(admitted)
         }",
        "job(admitted)",
        "job(_recorded)",
        "E0308",
    );
}

/// Creating two job frames requires two admissions.
#[test]
fn admission_is_consumed() {
    check(
        "use jillclimb::Activation;
         use jillclimb_frames::JobFrame;
         type Admission = <Activation as JobFrame>::JobContext;
         pub fn pair(first: Admission, second: Admission) -> [Activation; 2] {
             [Activation::job(first), Activation::job(second)]
         }",
        "job(second)",
        "job(first)",
        "E0382",
    );
}
