let n = 0;
try {
  let { [++n]: x } = null;
} catch {}
n;
