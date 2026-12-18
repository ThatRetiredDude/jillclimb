let n = 0;
let a = [];
let v = {
  valueOf: function() {
    return ++n === 1 ? 4294967298 : 2;
  },
};
let result = (a.length = v);
result === v && n === 2 && a.length === 2;
