let verified = false;
{
  const view = new DataView(new ArrayBuffer(8));
  view.setUint32(0, 0x7ff00001);
  view.setUint32(4, 0x13579bdf);
  const zero = new Number(-0);
  const wide = new Number(2 ** 67);
  const keys = new Map([[view.getFloat64(0), zero], [-0, wide]]);
  const format = Number.prototype.toString;
  delete Number.prototype.toString;
  Object.setPrototypeOf(wide, null);
  Promise.resolve(zero).then(alias => {
    verified = keys.get(NaN) === alias && zero === alias
      && Object.is(zero.valueOf(), -0) && keys.get(0) === wide
      && format.call(wide, 27) === "19b5f5f5fpid000"
      && view.getUint32(0) === 0x7ff00001
      && view.getUint32(4) === 0x13579bdf;
  });
}
verified;
