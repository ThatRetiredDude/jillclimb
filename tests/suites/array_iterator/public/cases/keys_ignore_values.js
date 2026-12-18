let source = { length: 1 };
Object.defineProperty(source, "0", {
  get: function() {
    throw 9;
  },
});
let it = Array.prototype.keys.call(source);
let first = it.next().value;
source.length = 2;
first === 0 && it.next().value === 1 && it.next().done;
