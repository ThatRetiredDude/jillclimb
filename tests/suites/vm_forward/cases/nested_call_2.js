function f() {
  "use strict";
  return this;
}
f.apply(-0, null);
