var view = new Int32Array(new SharedArrayBuffer(4)), log = "", first, second;
import("dep").then(m => {
  first = m;
  log += "A";
});
import("dep").then(m => {
  second = m;
  log += "B";
});
Promise.resolve().then(() => {
  log += "P";
});
