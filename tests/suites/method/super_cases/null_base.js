let n = 0,
  done = 0,
  key = {
    toString() {
      throw 1;
    },
  };
let o = {
  __proto__: null,
  f() {
    try {
      super[(n++, key)];
    } catch (e) {
      if (e.name === "TypeError") done++;
    }
    try {
      super[(n++, key)] = n++;
    } catch (e) {
      if (e.name === "TypeError") done++;
    }
    try {
      super[(n++, key)] += n++;
    } catch (e) {
      if (e.name === "TypeError") done++;
    }
    try {
      delete (super[(n++, key)]);
    } catch (e) {
      if (e.name === "ReferenceError") done++;
    }
  },
};
o.f();
done === 4 && n === 5;
