let n = 0;
it.return = 1;
try {
  for (const x of it) break;
} catch {
  n = 1;
}
n;
