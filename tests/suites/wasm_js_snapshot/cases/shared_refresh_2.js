try {
  w.mem.buffer;
  throw 1;
} catch (e) {
  if (e !== null) throw e;
}
old[0] = 42;
