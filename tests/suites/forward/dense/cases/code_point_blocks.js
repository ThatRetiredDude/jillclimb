const a = [];
let i = 0;
while (i < 10000) {
  a[i] = i;
  ++i;
}
const s = String.fromCodePoint.apply(null, a);
a.length = 0;
a[0] = 0x1F423;
a[1] = 0x41;
const t = Reflect.apply(String.fromCodePoint, null, a);
t === "🐣A" && s.length === 10000 && s.charCodeAt(0) === 0
  && s.charCodeAt(9999) === 9999 && a[2] === undefined;
