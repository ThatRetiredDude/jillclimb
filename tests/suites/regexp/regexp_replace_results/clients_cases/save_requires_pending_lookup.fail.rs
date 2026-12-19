//@ check-fail
//@ diagnostic-span: 9..59
use jillclimb_regexp_replace_names::Pending;
use jillclimb_regexp_substitute::Capture;
pub fn complete(read: Pending) {
    if let Ok(next) = read.save::<()>(&mut [], Capture::Absent) {
        let _ = next.save::<()>(&mut [], Capture::Absent);
        //~^ ERROR E0599
    }
}
