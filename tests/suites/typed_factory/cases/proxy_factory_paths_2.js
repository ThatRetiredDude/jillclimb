let n = 0, src = {};
src[Symbol.iterator] = function() {
  return {
    next() {
      n++;
      return {
        get value() {
          throw 7;
        },
      };
    },
    return() {
      throw 3;
    },
  };
};
let hit = false;
try {
  Uint8Array.from.call(function() {
    throw 2;
  }, src);
} catch (e) {
  hit = e === 7;
}
hit && n === 1;
