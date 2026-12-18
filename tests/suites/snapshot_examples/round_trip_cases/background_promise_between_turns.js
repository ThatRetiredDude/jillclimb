let release, trace = "";
const gate = new Promise(resolve => {
  release = resolve;
});
async function work(seed) {
  trace += "start";
  const delta = await gate;
  trace += "/wake";
  return seed + delta;
}
work(40).then(n => {
  trace += "/" + n;
});
Promise.resolve().then(() => {
  trace += "/queued";
});
trace === "start";
