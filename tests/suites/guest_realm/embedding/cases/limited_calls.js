const other = create();
function attempt(f, construct) {
  try {
    if (construct) new f();
    else f();
  } catch (e) {
    return e;
  }
}
function atLimit(f, construct) {
  const e = attempt(f, construct);
  return e;
}
other.RangeError !== RangeError;
