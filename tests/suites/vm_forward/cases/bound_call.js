const receiver = {};
function f(a, b, c, d) {
  "use strict";
  if (this !== receiver || d !== receiver) throw 1;
  return a * 100 + b * 10 + c;
}
const g = f.bind(receiver, 1).bind({}, 2);
if (g.length !== 2 || g.name !== "bound bound f" || g.prototype !== undefined)
  throw 2;
g.call(7, 3, receiver);
