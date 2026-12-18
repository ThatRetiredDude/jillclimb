async function f() {
  using a = x;
  if (a) { f(); }
  await using b = y;
}
