const short = new Intl.DurationFormat();
short.format({ nanoseconds: 1e24 }) === "999,999,999,999,999,983,222,784 ns";
