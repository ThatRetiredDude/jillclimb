use crate::generator::Cell;
use crate::generator::data::{batches, requests};

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    batches(family, |n| {
        requests(n).into_iter().enumerate().map(|(i, call)| {
            if i == 1 {
                call.reject("fixture: record unavailable")
            } else {
                call
            }
        })
    })
}
