//@ check-fail
//@ diagnostic-span: 5..27
use willclimb::{FuelLock, FuelTicket, GrantError};
pub fn fund<L: FuelLock>(ticket: FuelTicket<'_, L>) -> Result<(), GrantError> {
    ticket.grant(core::num::NonZeroUsize::MIN)?;
    ticket.grant_minimum()
    //~^ ERROR E0382
}
