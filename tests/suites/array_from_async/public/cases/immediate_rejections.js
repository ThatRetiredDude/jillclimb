var ok = false, s = {}, seen = 0;
Object.defineProperty(s, Symbol.asyncIterator, {
  get() {
    seen++;
    return 3;
  },
});
Object.defineProperty(s, Symbol.iterator, {
  get() {
    throw 1;
  },
});
Array.fromAsync(s, null).then(null, e => {
  ok = e instanceof TypeError && seen === 0;
});
seen === 0 && !ok;
