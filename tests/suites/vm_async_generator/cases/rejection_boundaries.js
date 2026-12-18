let n = 0, token = {};
function fail() {
  throw token;
}
async function* g(a = fail()) {
  n = -10;
}
try {
  g();
} catch (e) {
  if (e === token) n = 1;
}
const it = g(1), sync = (function*() {})();
function wrong(e) {
  if (e.name === "TypeError") n++;
}
it.next.call(1).then(null, wrong);
it.throw.call({}).then(null, wrong);
it.return.call(sync).then(null, wrong);
it.throw(token).then(null, e => {
  if (e === token) n++;
});
it.next().then(r => {
  if (r.done && r.value === undefined) n++;
});
n;
