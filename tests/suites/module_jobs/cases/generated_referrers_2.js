let values = [];
let other = Reflect.apply(Function, null, ["return import(\"dep\")"]);
a().then(v => {
  // Fresh keys must fit the native stack during module job dispatch.
  values[-9.9e77] = 7;
  Object.getOwnPropertyDescriptor(values, {
    toString() {
      return 99999999999n;
    },
  });
  values[
    {
      toString() {
        return -998877665544332211009988n;
      },
    }
  ] = 8;
  let typed = new Uint8Array(3);
  typed[undefined] = 9;
  if (typed["undefined"] !== 9) throw 1;
  // Installing an accessor after guest key coercion must also fit.
  const key = {
    toString() {
      return "extra";
    },
  };
  values.__defineGetter__(key, () => 7);
  values.__defineSetter__(key, () => {});
  if (values.extra !== 7) throw 1;
  // A new numeric descriptor key commits in the same bounded job.
  Object.defineProperty(
    values,
    {
      toString() {
        return -9.2e-199;
      },
    },
    { value: 9 },
  );
  if (values[-9.2e-199] !== 9) throw 1;
  const large = {
    toString() {
      return 134567891333n;
    },
  };
  if (
    !Reflect.defineProperty(values, large, {
      get() {
        return 2;
      },
    })
  ) throw 1;
  if (values[134567891333n] !== 2) throw 1;
  const boxed = Object("str");
  if (!Reflect.defineProperty(boxed, large, { value: 7 })) throw 1;
  if (boxed[134567891333n] !== 7) throw 1;
  const proxy = new Proxy(values, {
    defineProperty(t, k, d) {
      return Reflect.defineProperty(t, k, d);
    },
  });
  Object.defineProperty(
    proxy,
    {
      toString() {
        return -67.33e102;
      },
    },
    { value: 4 },
  );
  if (values[-67.33e102] !== 4) throw 1;
  values[0] = v;
});
b().then(v => values[1] = v);
nested()().then(v => values[2] = v);
other().then(v => values[3] = v);
