//@ check-fail
//@ diagnostic-span: 1..51
use willclimb_task::{Error, Host, Selector};
pub async fn move_results<H: Host>(
    selector: Selector<'_, '_, H>, base: usize, arity: usize,
) -> Result<(), Error> {
    selector.keep_after(base, arity, |_| Ok(())).await?;
selector.keep_after(base, arity, |_| Ok(())).await
//~^ ERROR E0382
}
