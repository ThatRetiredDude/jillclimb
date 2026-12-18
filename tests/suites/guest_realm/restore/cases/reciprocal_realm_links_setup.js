let a = child(), b = child();
let f = a.eval("() => globalThis"), g = b.eval("() => globalThis");
a.foreign = g;
b.foreign = f;
