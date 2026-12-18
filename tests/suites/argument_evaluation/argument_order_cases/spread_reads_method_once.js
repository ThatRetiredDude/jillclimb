let reads = 0;
const sequence = {
  get [Symbol.iterator]() {
    ++reads;
    return function*() {
      yield 7;
    };
  },
};
function first(x) {
  return x;
}
first(...sequence) === 7 && reads === 1;
