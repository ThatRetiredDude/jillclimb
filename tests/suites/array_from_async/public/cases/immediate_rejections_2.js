var ok = false, s = {};
s[Symbol.asyncIterator] = 3;
Object.defineProperty(s, Symbol.iterator, {
  get() {
    throw 1;
  },
});
Array.fromAsync(s).then(null, e => {
  ok = e instanceof TypeError;
});
!ok;
