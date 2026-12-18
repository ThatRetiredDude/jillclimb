function f(x, y) {
  return { args: arguments, read: () => x + "|" + y };
}
const a = f(17, 17), b = f(17, 17);
delete a.args[0];
