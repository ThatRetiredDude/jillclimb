let trace = "", error;
const s = new AsyncDisposableStack(), a = {}, b = {};
s.adopt(a, v => ({
  get then() {
    trace += "g";
    return function(resolve, reject) {
      trace += "h";
      reject(v);
      resolve(0);
      throw 1;
    };
  },
}));
s.defer(() => {
  trace += "d";
  throw b;
});
s.disposeAsync().catch(e => {
  trace += "e";
  error = e;
});
s.disposeAsync().then(() => {
  trace += "r";
});
s.disposed && trace === "dg";
