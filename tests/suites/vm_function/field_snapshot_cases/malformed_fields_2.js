let other,
  arrow = () => 0,
  empty = class {},
  scoped = class S {
    x;
  };
let C = class {
  [(other = () => 1, "a")] = 1;
  b = 2;
};
C;
