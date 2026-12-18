function f(x) {
  "use strict";
  return this === x;
}
const receiver = {};
f.call(...[receiver], ...[receiver]);
