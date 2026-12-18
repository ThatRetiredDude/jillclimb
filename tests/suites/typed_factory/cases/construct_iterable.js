let log = "", src = {};
src[Symbol.iterator] = function() {
  if (this !== src) throw 11;
  let k = 0;
  return {
    get next() {
      log += "n";
      return function() {
        log += "s";
        if (k++ === 2) return { done: true };
        return {
          value: {
            valueOf() {
              log += "v";
              return k;
            },
          },
        };
      };
    },
    return() {
      log += "r";
      throw 12;
    },
  };
};
let a = new Uint8Array(src);
log === "nsssvv" && a.length === 2 && a[0] === 3 && a[1] === 3;
