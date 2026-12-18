let G = (function*() {}).constructor;
let f = G("x", "return x + (yield eval(\"x\"))");
let iter = f(5);
f.name === "anonymous" && f.length === 1 && iter.next().value === 5;
