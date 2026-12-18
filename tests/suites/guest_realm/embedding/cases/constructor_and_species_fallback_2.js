let a = other.Array(1, 2);
let local = Array.prototype.map.call(a, x => x);
a.constructor = { [Symbol.species]: other.Array };
let foreign = Array.prototype.map.call(a, x => x);
Object.getPrototypeOf(local) === Array.prototype
  && Object.getPrototypeOf(foreign) === other.Array.prototype
  && foreign[1] === local[1] && foreign[1] === 2;
