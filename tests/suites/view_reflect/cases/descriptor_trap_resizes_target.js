var b = new ArrayBuffer(1, { maxByteLength: 2 }), a = new Uint8Array(b);
var size = 0, calls = 0;
var d = new Proxy(
  {
    value: {
      valueOf() {
        calls++;
        return 259;
      },
    },
  },
  {
    has(o, k) {
      if (k === "set") b.resize(size);
      return k in o;
    },
  },
);
var missing = !Reflect.defineProperty(a, 0, d) && calls === 0 && a.length === 0;
size = 2;
missing && Reflect.defineProperty(a, 1, d) && calls === 1
  && a.length === 2 && a[0] === 0 && a[1] === 3;
