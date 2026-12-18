let closes = 0, reads = 0, a, π;
const it = {
  [Symbol.iterator]() {
    return this;
  },
  get next() {
    ++reads;
  },
  return() {
    ++closes;
    return {};
  },
};
[] = it;
try {
  [a, π] = it;
  throw 1;
} catch (e) {
  if (
    !(e instanceof TypeError)
    || e.message !== "iterator.next is undefined (near '...[a, π]...')"
  ) throw e;
}
10 * reads + closes;
