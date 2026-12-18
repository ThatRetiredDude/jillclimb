const op = Iterator.prototype.join, marker = {}, other = {};
const bad = {
  toString() {
    throw marker;
  },
};
let log = "", caught = 0, steps = 0, value = bad;
const src = {
  get next() {
    log += "N";
    return function() {
      if (++steps > 2) throw other;
      log += "V";
      return { value };
    };
  },
  get return() {
    log += "R";
    return function() {
      log += "C";
      if (this !== src || arguments.length) throw 4;
      throw other;
    };
  },
};
try {
  op.call(null, bad);
} catch (e) {
  if (e instanceof TypeError) caught++;
}
try {
  op.call(src, bad);
} catch (e) {
  if (e === marker) caught++;
}
try {
  op.call(src, Symbol());
} catch (e) {
  if (e instanceof TypeError) caught++;
}
try {
  op.call(src);
} catch (e) {
  if (e === marker) caught++;
}
value = Symbol();
try {
  op.call(src);
} catch (e) {
  if (e instanceof TypeError) caught++;
}
log === "RCRCNVRCNVRC" && caught === 5;
