function probe(block) {
  let log = "";
  const data = {};
  const target = new Proxy(data, {
    defineProperty(t, k, d) {
      if (!(d.writable && d.enumerable && d.configurable)) throw 1;
      log += k;
      return k !== block && Reflect.defineProperty(t, k, d);
    },
    set(t, k, v) {
      if (k !== "length" || v !== 3) throw 2;
      log += "l";
      if (block === k) return false;
      t.length = v;
      return true;
    },
  });
  const a = [];
  a.constructor = {
    [Symbol.species]: function() {
      return target;
    },
  };
  const input = {
    length: 2,
    [Symbol.isConcatSpreadable]: true,
    get 1() {
      log += "g";
      return 8;
    },
  };
  try {
    const result = a.concat(7, input);
    return block === "" && result === target && log === "0g2l"
      && data[0] === 7 && !(1 in data) && data[2] === 8 && data.length === 3;
  } catch (e) {
    if (!(e instanceof TypeError) || "length" in data || 1 in data)
      return false;
    if (block === "0") return log === "0" && !(0 in data) && !(2 in data);
    if (block === "2") return log === "0g2" && data[0] === 7 && !(2 in data);
    return block === "length" && log === "0g2l" && data[0] === 7
      && data[2] === 8;
  }
}
probe("") && probe("0") && probe("2") && probe("length");
