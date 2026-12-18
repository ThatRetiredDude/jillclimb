let gate = Promise.withResolvers(), item = {}, got = "", closed = 0;
async function* make(n = 4) {
  try {
    n += await gate.promise;
    yield n;
  } finally {
    closed++;
  }
}
let a = make(), alias = a;
a.next().then(x => {
  if (!x.done && x.value === 7) got += "n";
});
alias.return(item).then(x => {
  if (x.done && x.value === item) got += "r";
});
a.throw(item).catch(x => {
  if (x === item) got += "t";
});
a.next().then(x => {
  if (x.done && x.value === undefined) got += "d";
});
closed === 0;
