let g = child(), view = new Int32Array(new SharedArrayBuffer(4));
g.wait = g.Atomics.waitAsync(view, 0, 0).value;
let make = g.Function(
  "x",
  "return {args: arguments, read: () => x, task: (async () => [await wait, x])()}",
);
let item = make(3), result;
item.task.then(a => {
  result = a;
});
item.args[0] = 5;
item.read() === 5 && result === undefined;
