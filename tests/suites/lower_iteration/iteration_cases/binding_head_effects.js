let x = null, n = 1;
try {
  for (const { a: x } in x);
} catch {
  n += 2;
}
n;
