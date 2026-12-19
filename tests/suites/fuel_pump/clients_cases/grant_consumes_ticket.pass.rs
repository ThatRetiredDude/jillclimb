//@ check-pass
use willclimb::{FuelLock, FuelTicket, GrantError};
pub fn fund<L: FuelLock>(ticket: FuelTicket<'_, L>) -> Result<(), GrantError> {
    ticket.grant(core::num::NonZeroUsize::MIN)?;
    Ok(())
}
