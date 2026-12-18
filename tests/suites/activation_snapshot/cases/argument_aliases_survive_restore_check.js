b.set(42);
b.args[1] = 21;
c.set(d.args);
Object.defineProperty(c.args, "1", { writable: false });
Object.defineProperty(d.args, "1", {
  get() {
    return a.args[1];
  },
});
delete a.args[1];
b.args[0] === 3 && b.read() === 42 && c.args[1] === d.args && d.read() === 7;
