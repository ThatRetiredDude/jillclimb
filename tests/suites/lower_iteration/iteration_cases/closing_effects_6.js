it.return = 1;
try {
  for (const x of it) throw 73;
} catch (e) {
  e;
}
