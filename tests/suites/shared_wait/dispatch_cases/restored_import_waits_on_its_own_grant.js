var view = new Int32Array(new SharedArrayBuffer(8)), trace = "";
var first, second, release;
import("dep").then(m => {
  first = m;
  trace += "1";
});
import("dep").then(m => {
  second = m;
  trace += "2";
});
view.buffer;
