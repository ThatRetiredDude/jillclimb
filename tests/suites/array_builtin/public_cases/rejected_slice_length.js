const array = [7];
const result = {};
let rejected = false;
array.constructor = {
  [Symbol.species]: function() {
    return new Proxy(result, {
      set(t, key, n) {
        rejected = key === "length" && n === 1 && t[0] === 7;
        return false;
      },
    });
  },
};
try {
  array.slice();
  false;
} catch (e) {
  e instanceof TypeError && rejected && result[0] === 7
    && !("length" in result);
}
