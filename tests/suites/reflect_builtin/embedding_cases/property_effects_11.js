let log = 0;
let key = {};
let val = {};
let arr = [];
key.toString = function() {
  log = log * 10 + 1;
  return "length";
};
val.valueOf = function() {
  log = log * 10 + 3;
  return 2;
};
let attrs = {
  get value() {
    log = log * 10 + 2;
    return val;
  },
};
Reflect.defineProperty(arr, key, attrs) && arr.length === 2 && log === 1233;
