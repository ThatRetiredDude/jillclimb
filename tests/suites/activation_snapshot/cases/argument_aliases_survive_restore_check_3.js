Object.defineProperty(c.args, "1", { writable: true });
c.args[1] = false;
a.read() === later && c.read() === a && d.args[1][1] === false;
