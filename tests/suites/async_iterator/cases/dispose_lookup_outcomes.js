const dispose = (async function*() {})()[Symbol.asyncDispose], token = {};
let trace = "";
dispose.call(null).catch(e => {
  trace += e instanceof TypeError ? "n" : "?";
});
dispose.call({}).then(v => {
  trace += v === undefined ? "a" : "?";
});
dispose.call({ return: false }).catch(e => {
  trace += e instanceof TypeError ? "t" : "?";
});
dispose.call({
  get return() {
    trace += "g";
    throw token;
  },
})
  .catch(e => {
    trace += e === token ? "e" : "?";
  });
trace === "g";
