let a = child(), b = child();
let x = a.eval("(function*(){yield globalThis})()");
let y = b.eval("(function*(){yield globalThis})()");
let mapped = a.Function("n", "return arguments")(1);
let unmapped = b.Function("n=2", "return arguments")(2);
y.next().value === b;
