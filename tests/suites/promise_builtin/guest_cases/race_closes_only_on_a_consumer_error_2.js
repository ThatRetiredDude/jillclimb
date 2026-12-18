trace = 0;
C.resolve = n => n;
iterable[Symbol.iterator] = () => ({
  next: () => {
    throw 2;
  },
  return: () => {
    trace = 3;
  },
});
C.race(iterable);
trace;
