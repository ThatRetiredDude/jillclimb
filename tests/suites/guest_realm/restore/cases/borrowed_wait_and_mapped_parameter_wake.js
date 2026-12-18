item.args[0] = 7;
delete item.args[0];
item.args[0] = 9;
Atomics.notify(view, 0) === 1 && item.read() === 7 && result === undefined;
