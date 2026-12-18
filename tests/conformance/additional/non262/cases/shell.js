var reported = false;
function assertEq(actual, expected) {
  assert(!reported && Object.is(actual, expected));
}
function assertEqArray(actual, expected) {
  var n = actual.length;
  assertEq(n, expected.length);
  for (var i = 0; i < n; i++) assertEq(actual[i], expected[i]);
}
function reportCompare(expected, actual, description) {
  assert(
    !reported && Object.is(expected, actual)
      && ((expected === true && description === undefined)
        || (Object.is(expected, 0) && description === "ok")),
  );
  reported = true;
  print(" PASSED! " + (description === undefined ? "" : description));
}
