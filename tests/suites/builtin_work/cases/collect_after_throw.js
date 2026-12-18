let err = {}, caught, reads = 0, closed = 0;
let i = {
  next() {
    if (++reads === 1) return { value: 8 };
    if (reads === 2)
      return {
        get value() {
          throw err;
        },
      };
    return { done: true };
  },
  return() {
    closed++;
  },
};
try {
  Iterator.prototype.toArray.call(i);
} catch (e) {
  caught = e;
}
const a = Iterator.prototype.toArray.call(i);
a.length === 0 && caught === err && reads === 3 && closed === 0;
