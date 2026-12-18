let reason = new TypeError();
Promise.resolve().then(() =>
  Object.setPrototypeOf(reason, RangeError.prototype)
);
throw reason;
