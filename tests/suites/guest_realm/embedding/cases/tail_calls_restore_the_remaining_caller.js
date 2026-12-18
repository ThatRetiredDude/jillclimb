"use strict";
let g = create(), foreign;
function local(n) {
  if (!n) return globalThis;
  return foreign(n - 1);
}
g.local = local;
foreign = g.Function(
  "n",
  "\"use strict\"; if (!n) return globalThis; return local(n-1)",
);
local(70) === globalThis && local(71) === g;
