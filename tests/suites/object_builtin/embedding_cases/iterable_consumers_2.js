let sym = Symbol();
let groups = Object.groupBy([5, 6, 7], (v, i) => i === 1 ? sym : -0);
Object.getPrototypeOf(groups) === null && groups[sym][0] === 6
  && groups[0][0] === 5 && groups[0][1] === 7 && groups[0].length === 2;
