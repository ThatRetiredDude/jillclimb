try {
  if (join() !== block) throw 1;
  xor ? Atomics.xor(cells, 0, 3) : Atomics.add(cells, 0, 7);
} catch (e) {
  -1;
}
