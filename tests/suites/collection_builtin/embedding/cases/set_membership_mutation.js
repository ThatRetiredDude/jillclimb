function exercise(method) {
  let a = new Set([1, 2]), seen = "";
  let b = {
    size: 2,
    keys() {
      throw "keys";
    },
    has(x) {
      seen += x;
      if (x === 1) {
        a.delete(2);
        a.add(3);
      }
      return x !== 2;
    },
  };
  let result = a[method](b);
  return seen + "/" + Array.from(result).join(",");
}
exercise("difference") === "12/2" && exercise("intersection") === "13/1,3";
