let trace = 0;
async function step(n) {
  try {
    const a = await n;
    const b = await Promise.resolve(a);
    return b + 1;
  } catch (e) {
    return 8;
  }
}
step(3).then(n => {
  trace = trace * 10 + n;
});
step(5).then(n => {
  trace = trace * 10 + n;
});
trace;
