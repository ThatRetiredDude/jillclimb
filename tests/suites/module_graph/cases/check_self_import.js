import * as ns from "0";
function fails(fn, kind) {
  try {
    fn();
  } catch (e) {
    if (e instanceof kind) return;
    throw e;
  }
  throw 1;
}
