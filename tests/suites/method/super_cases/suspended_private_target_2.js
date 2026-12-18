target = new A({});
new A(original);
g.next(7).done && A.read(original) === 7 && B.read(original) === 0
  && A.read(target) === 0;
