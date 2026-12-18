let a = [9];
let s = Symbol();
a[s] = 2;
let k = Reflect.ownKeys(a);
k[0] === "0" && k[1] === "length" && k[2] === s;
