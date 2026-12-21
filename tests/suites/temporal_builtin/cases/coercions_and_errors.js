let order = 0;
function n(v) {
  return {
    valueOf: function() {
      order = order * 10 + v;
      return v;
    },
  };
}
const date = new Temporal.PlainDate(n(1), n(2), n(3));
// A BigInt component fails only after earlier conversions.
function rejectsInOrder() {
  let calls = 0;
  const component = { valueOf() { calls++; return 2; } };
  try {
    new Temporal.PlainDate(component, 1n, component);
    return false;
  } catch (error) {
    if (!(error instanceof TypeError) || calls !== 1) return false;
  }
  // The left operand can throw before either the right operand or options.
  const marker = {};
  const left = { get year() { throw marker; }, month: 1, day: 2 };
  try {
    Temporal.PlainDate.compare(left, 1n);
    return false;
  } catch (error) {
    if (error !== marker) return false;
  }
  try {
    Temporal.PlainDate.from(left, 1n);
    return false;
  } catch (error) {
    return error === marker;
  }
}
order === 123 && date.day === 3 && rejectsInOrder();
