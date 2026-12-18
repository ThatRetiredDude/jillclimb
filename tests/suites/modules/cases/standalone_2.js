if (this !== undefined || (() => this)() !== undefined) throw 1;
saved = step;
if (value !== undefined) throw 2;
{
  var value = 40;
}
var value;
export function step() {
  return ++value;
}
export { value as current };
123;
