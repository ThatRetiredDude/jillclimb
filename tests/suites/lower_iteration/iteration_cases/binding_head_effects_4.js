let x = 1;
try {
  for ({ a: x } of null);
} catch {
  x = 4;
}
x;
