let n = 0,
  x = 7,
  o = Object.create(new Proxy(
    {},
    {
      has() {
        ++n;
        return false;
      },
      get() {
        throw 1;
      },
    },
  ));
with (o) x === 7 && n === 2;
