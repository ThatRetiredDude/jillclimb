let order = 0;
const value = {
  toJSON: function(k) {
    if (k !== "a" || this !== value) throw 1;
    order = order * 10 + 2;
    return 7;
  },
};
const root = { a: value };
const text = JSON.stringify(root, function(k, v) {
  if (k === "") {
    if (this[""] !== root) throw 2;
    order = 1;
    return v;
  }
  if (this !== root || this.a !== value) throw 3;
  order = order * 10 + 3;
  return JSON.rawJSON(JSON.stringify(v, function(k, n) {
    order = order * 10 + 4;
    return n + 1;
  }));
});
text === "{\"a\":8}" && order === 1234;
