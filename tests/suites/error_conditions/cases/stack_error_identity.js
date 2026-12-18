const Original = RangeError;
RangeError = TypeError;
function recurse() {
  return 1 + recurse();
}
function spread() {
  return 1 + spread(...[]);
}
function take(f) {
  try {
    f();
  } catch (error) {
    return error;
  }
}
const a = take(recurse), b = take(spread);
a !== b && a instanceof Original && b instanceof Original;
