function check(method) {
  const set = new Set([1, 2]);
  let trace = "";
  const keys = {
    size: 0,
    has() {
      throw "has";
    },
    keys() {
      trace += "k";
      return {
        next() {
          trace += "n";
          return { value: 2 };
        },
        return() {
          trace += "r";
          set.delete(2);
          set.add(3);
          return {};
        },
      };
    },
  };
  const members = {
    size: 2,
    keys() {
      throw "keys";
    },
    has(x) {
      trace += x;
      return x === 1 && !set.isDisjointFrom(keys);
    },
  };
  const out = set[method](members);
  return out !== set && trace + "/" + Array.from(set) + "/" + Array.from(out);
}
check("difference") === "1knr2/1,3/2"
  && check("intersection") === "1knr3/1,3/1";
