"use strict";
function* write() {
  return missing = yield 1;
}
let iterator = write();
iterator.next().value;
