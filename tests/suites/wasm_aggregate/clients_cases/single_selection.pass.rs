//@ check-pass
use willclimb_task::{Error, Host, Selector};
pub async fn move_results<H: Host>(
    selector: Selector<'_, '_, H>, base: usize, arity: usize,
) -> Result<(), Error> {
    selector.keep_after(base, arity, |_| Ok(())).await?;
    Ok(())
}
