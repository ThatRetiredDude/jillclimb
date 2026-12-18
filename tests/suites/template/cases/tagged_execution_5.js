let f = s => s;
let a = f`x`;
Object.isFrozen(a) && Object.isFrozen(a.raw)
  && Object.getPrototypeOf(a.raw) === Array.prototype;
