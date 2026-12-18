let resume, gate = new Promise(resolve => resume = resolve), log = 0, stage = 0;
async function* g() {
  stage = 1;
  stage = yield gate;
  let last = yield 7;
  return last;
}
let it = g();
it.next().then(r => {
  if (stage === 2 && !r.done) log = r.value;
});
it.next(2).then(r => {
  if (!r.done) log = log * 10 + r.value;
});
it.next(3).then(r => {
  if (r.done) log = log * 10 + r.value;
});
it.next(4).then(r => {
  if (r.done && r.value === undefined) log = log * 10 + 4;
});
stage;
