let seen = 0;
const obj = { constructor: {} };
obj.constructor[Symbol.species] = () => {
  seen = 4;
};
obj.cleanup = Promise.prototype.finally;
obj.then = () => {
  seen = 8;
};
try {
  obj.cleanup(1);
} catch (e) {
  seen = seen + 1;
}
seen;
