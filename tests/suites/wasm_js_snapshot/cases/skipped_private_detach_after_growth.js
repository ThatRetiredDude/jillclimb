try {
  mem.grow(1);
  throw 1;
} catch (e) {
  if (e !== null) throw e;
}
old[0] = 7;
