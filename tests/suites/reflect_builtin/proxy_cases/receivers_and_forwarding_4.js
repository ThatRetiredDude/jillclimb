let r = new Proxy(
    {},
    {
      getOwnPropertyDescriptor() {
        throw 1;
      },
    },
  ),
  n = 0;
Reflect.set(
  {
    set x(v) {
      if (this === r) n = v;
    },
  },
  "x",
  3,
  r,
) && n === 3;
