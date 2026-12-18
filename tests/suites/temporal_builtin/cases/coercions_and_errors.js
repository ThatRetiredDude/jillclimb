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
order === 123 && date.day === 3;
