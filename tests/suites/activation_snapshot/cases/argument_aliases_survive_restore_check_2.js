a.args[1] = c.args;
c.set(a);
d.set(99999999999999999999n);
a.args[0] === 1 && a.args.callee === 0 && a.args.length === 0
  && a.read().a === a && c.read() === a && c.args[1] === d.args
  && d.args[1] === c.args && d.read() === 99999999999999999999n;
