let log = 0;
const p = new Promise(resolve => {
  log = 1;
  resolve(2);
});
p.then(n => {
  log = log * 10 + n;
  return 4;
}).then(n => {
  log = log * 10 + n;
});
p.then(() => {
  log = log * 10 + 3;
});
log;
