var trace = 0;
const reason = {};
function C(exec) {
  exec(result => {
    if (result[0].status !== "rejected" || result[0].reason !== reason)
      throw 1;
    trace++;
    try {
      trace += new ArrayBuffer(8).byteLength;
    } catch (e) {
      trace = 101;
    }
    Promise.resolve().then(() => {
      trace++;
    });
  }, e => {
    trace = 201;
  });
}
C.resolve = value => value;
Promise.allSettled.call(C, [Promise.reject(reason)]);
Promise.resolve().then(() => {
  trace *= 2;
});
trace;
