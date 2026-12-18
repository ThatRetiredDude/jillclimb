let ok;
try {
  throw 1;
} catch (x) {
  ok = eval("'use strict';var x=2;x") === 2 && x === 1;
}
ok && !("x" in globalThis);
