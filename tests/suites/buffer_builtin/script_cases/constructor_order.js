var n = 0, target = ArrayBuffer.bind(null);
Object.defineProperty(target, "prototype", {
  get: function() {
    throw 99;
  },
});
try {
  Reflect.construct(ArrayBuffer, [3, { maxByteLength: 2 }], target);
} catch (e) {
  if (e instanceof RangeError) n++;
}
try {
  new ArrayBuffer(-1, {
    get maxByteLength() {
      throw 8;
    },
  });
} catch (e) {
  if (e instanceof RangeError) n++;
}
try {
  new ArrayBuffer(0, {
    get maxByteLength() {
      throw 5;
    },
  });
} catch (e) {
  if (e === 5) n++;
}
n === 3
  && new ArrayBuffer(0, { maxByteLength: { valueOf: () => undefined } })
    .resizable
  && !new ArrayBuffer(0, { maxByteLength: undefined }).resizable;
