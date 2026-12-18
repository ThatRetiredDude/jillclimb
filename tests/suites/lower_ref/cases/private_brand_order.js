function make() {
  return class {
    #x = 0;
    test(o) {
      if (#x in o || !(#x in this)) return 0;
      let n = 0;
      try {
        o.#x = ++n;
      } catch (e) {
        if (e.name === "TypeError") n += 2;
      }
      try {
        o.#x += ++n;
      } catch (e) {
        if (e.name === "TypeError") n += 4;
      }
      return n;
    }
  };
}
let A = make(), B = make();
new A().test(new B());
