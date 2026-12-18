let resume, gate = new Promise(r => resume = r), n = 0, token = {};
async function* g() {
  n = -100;
  yield 0;
}
let it = g();
it.return(gate).then(r => {
  if (r.done) n = n * 10 + r.value;
});
it.next().then(r => {
  if (r.done && r.value === undefined) n = n * 10 + 2;
});
it.throw(token).then(null, e => {
  if (e === token) n = n * 10 + 3;
});
it.return(Promise.resolve(4)).then(r => {
  if (r.done) n = n * 10 + r.value;
});
