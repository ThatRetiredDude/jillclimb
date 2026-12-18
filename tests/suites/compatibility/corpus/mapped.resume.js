saved.args[0] = 99;
const before = saved.read();
saved.args[1] = 42;
before === 40 && saved.read() === 42 && saved.missing() === undefined;
