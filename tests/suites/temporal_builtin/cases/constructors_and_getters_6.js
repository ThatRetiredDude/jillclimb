const dur = new Temporal.Duration(-2, -1);
dur.sign === -1 && !dur.blank && dur.abs().months === 1
  && dur.negated().years === 2;
