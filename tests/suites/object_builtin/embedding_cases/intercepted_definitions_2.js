let reason = {},
  seen,
  writes = 0,
  t = new Proxy(
    {},
    {
      defineProperty() {
        writes++;
        return true;
      },
    },
  );
let props = new Proxy(
  {
    first: { value: 1 },
    get last() {
      throw reason;
    },
  },
  {},
);
try {
  Object.defineProperties(t, props);
} catch (e) {
  seen = e;
}
seen === reason && writes === 0;
