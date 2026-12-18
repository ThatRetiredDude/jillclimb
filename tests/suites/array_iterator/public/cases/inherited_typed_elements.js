var t = new Uint8Array(1);
var src = { length: 2 };
Object.setPrototypeOf(src, t);
var it = Array.prototype.values.call(src);
t[0] = 42;
var a = it.next(), b = it.next();
!a.done && a.value === 42 && !b.done && b.value === undefined && it.next().done;
