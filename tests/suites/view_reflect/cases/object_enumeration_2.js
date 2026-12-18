var a = new Uint8Array(2);
var k = Symbol();
Object.defineProperty(a, "hidden", { value: "value" });
a[k] = 8;
var s = Object.getOwnPropertySymbols(a), names = Object.getOwnPropertyNames(a);
names.length === 3 && names[2] === "hidden" && s.length === 1 && s[0] === k;
