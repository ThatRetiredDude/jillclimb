function add(x) {
  "use strict";
  return this + x;
}
const bound = add.bind(1234567890123456789012345n, -1234567890123456789012344n);
