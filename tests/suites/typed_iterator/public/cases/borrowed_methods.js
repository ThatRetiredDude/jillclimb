let b = new ArrayBuffer(2), view = new DataView(b), a = new Uint8Array(b);
Object.defineProperty(a, "length", {
  get: function() {
    throw 17;
  },
});
let values = a[Symbol.iterator](), entries = Array.prototype.entries.call(a);
let keys = a.keys(), ordinary = [19].values();
view.setUint8(0, 42);
let item = entries.next().value;
values.next === ordinary.next && values.next().value === 42
  && keys.next().value === 0
  && item[0] === 0 && item[1] === 42 && ordinary.next().value === 19;
