let tdz;
try {
  notYet = 2;
  const notYet = 1;
} catch (e) {
  tdz = e;
}
const sloppy = function name() {
  name = 1;
  return name;
};
const strict = function name() {
  "use strict";
  name = 1;
};
let error;
try {
  strict();
} catch (e) {
  error = e;
}
tdz instanceof ReferenceError && sloppy() === sloppy
  && error instanceof TypeError
  && error.message === "cannot reassign an immutable binding";
