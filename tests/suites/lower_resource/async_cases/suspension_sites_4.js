async function* f() {
  for (await using a = x; a;) yield a;
}
