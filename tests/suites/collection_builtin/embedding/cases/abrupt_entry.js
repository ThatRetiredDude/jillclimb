function check(stop) {
  let trace = "", reason = {}, caught;
  let entry = new Proxy(
    {},
    {
      get(t, p) {
        trace += p;
        if (p === stop) throw reason;
      },
    },
  );
  let seq = {
    next() {
      return { value: entry };
    },
    return() {
      trace += "r";
      throw null;
    },
  };
  seq[Symbol.iterator] = () => seq;
  try {
    new Map(seq);
  } catch (e) {
    caught = e;
  }
  return caught === reason && trace === (stop === "0" ? "0r" : "01r");
}
check("0") && check("1");
