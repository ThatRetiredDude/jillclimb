let depth = 0;
const source = {
  return() {
    if (++depth < 128) Iterator.prototype.map.call(this, null);
    throw 1;
  },
};
let primary = false;
try {
  Iterator.prototype.find.call(source, false);
} catch (error) {
  primary = error.message === "predicate must be a function";
}
primary && depth === 128;
