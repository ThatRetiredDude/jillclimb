const parent = {
  set x(v) {
    throw 11;
  },
};
const t = { __proto__: parent, ...{ x: 42 } };
t.x === 42;
