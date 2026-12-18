let other = create();
let p = other.Promise.resolve(3);
let log = 0;
let q = p.then(x => {
  log = x;
  return [x];
});
let result = q.then(
  other.Function("arg", "globalThis.saved = arg; throw new RangeError()"),
);
result.catch(e => {
  if (e instanceof other.RangeError && !(e instanceof RangeError)) log *= 10;
});
log === 0 && Object.getPrototypeOf(q) === other.Promise.prototype
  && Object.getPrototypeOf(result) === other.Promise.prototype;
