let seen,
  fn = () => 1,
  p = new Proxy(
    {},
    {
      getOwnPropertyDescriptor(t, k) {
        seen = k;
        return { configurable: true, get: fn };
      },
    },
  );
let child = Object.create(p);
!Object.hasOwn(child, 523901) && child.__lookupGetter__(523901) === fn
  && typeof seen === "string" && Number(seen) === 523901;
