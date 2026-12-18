let n = 0, x;
try {
  ({ "\ud800": x = ++n } = null);
  throw 1;
} catch (e) {
  if (
    !(e instanceof TypeError)
    || e.message !== "cannot extract '\ud800' from null or undefined"
  )
    throw e;
}
try {
  ({ [++n]: x = ++n } = undefined);
  throw 2;
} catch (e) {
  if (
    !(e instanceof TypeError)
    || e.message !== "object pattern received null or undefined"
  ) throw e;
}
n;
