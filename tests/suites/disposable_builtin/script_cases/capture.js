let count = 0;
let x = {
  [Symbol.dispose]() {
    if (this === x && arguments.length === 0) count = count * 10 + 1;
  },
};
{
  using s = new DisposableStack();
  if (s.use(null) !== null || s.use(x) !== x) throw 1;
  x[Symbol.dispose] = function() {
    throw 2;
  };
  if (
    s.adopt(x, function(v) {
      "use strict";
      if (this === undefined && v === x && arguments.length === 1)
        count = count * 10 + 2;
    }) !== x
  ) throw 3;
  s.defer(function() {
    "use strict";
    if (s.disposed && this === undefined && arguments.length === 0) count = 3;
    s.dispose();
  });
}
count === 321;
