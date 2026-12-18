const marker = {},
  bad = {
    toString() {
      log += "x";
      throw marker;
    },
  };
let log = "", calls = 0, reads = 0, first;
const src = {
  next() {
    if (++calls > 4) throw 1;
    return { value: calls === 2 ? marker : calls };
  },
  return() {
    log += "o";
    throw 2;
  },
};
const w = Iterator.prototype.windows.call(src, 3);
const f = w.flatMap(function(row, index) {
  if (index === 0) {
    first = row;
    return [row[0]];
  }
  if (index !== 1 || row[0] !== marker || row[1] !== 3 || row[2] !== 4) throw 3;
  return {
    get next() {
      let blocked = false;
      try {
        f.next();
      } catch (e) {
        blocked = e instanceof TypeError;
      }
      if (!blocked) throw 4;
      log += "g";
      return function() {
        if (++reads > 2) throw 5;
        log += "n";
        return { value: reads === 1 ? undefined : bad };
      };
    },
    return() {
      log += "i";
      throw 6;
    },
  };
});
const alias = f, value = f.next().value;
first[1] = null;
value === 1 && calls === 3 && log === "";
