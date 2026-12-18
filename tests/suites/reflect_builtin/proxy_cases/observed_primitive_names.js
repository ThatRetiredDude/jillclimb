let n = 123890,
  seen,
  child = Object.create(new Proxy(
    {},
    {
      get(t, k, r) {
        seen = k;
        return r === child;
      },
    },
  ));
Reflect.get(child, {
  toString() {
    return n;
  },
})
  && typeof seen === "string" && Number(seen) === n;
