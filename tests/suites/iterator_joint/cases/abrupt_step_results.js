let closed = 0, errors = 0;
for (const next of [() => 0, () => ({
  get done() {
    throw 9;
  },
}), () => ({
  get value() {
    throw 9;
  },
})]) {
  const h = Iterator.zip([
    {
      next,
      return() {
        throw 8;
      },
    },
    {
      return() {
        closed++;
        return false;
      },
    },
  ]);
  try {
    h.next();
  } catch (e) {
    if (closed === 1 ? e instanceof TypeError : e === 9) errors++;
  }
  if (!h.next().done) throw 7;
}
closed === 3 && errors === 3;
