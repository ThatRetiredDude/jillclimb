let reason = {},
  caught,
  n = 0,
  p = new Proxy(
    { x: 1, y: 2 },
    {
      getOwnPropertyDescriptor(t, k) {
        if (k === "y") throw reason;
        return { configurable: true, enumerable: false };
      },
    },
  );
try {
  for (let key in p) throw 1;
} catch (e) {
  caught = e;
}
for (let key in new Proxy({ z: 3 }, {})) n++;
caught === reason && n === 1;
