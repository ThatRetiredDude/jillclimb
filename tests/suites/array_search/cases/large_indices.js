let p = { length: Infinity, "9007199254740990": 7 }, a = Array.prototype;
a.at.call(p, -1) === 7 && a.at.call(p, Infinity) === undefined
  && a.indexOf.call(p, 7, -1) === 9007199254740990
  && a.lastIndexOf.call(p, 7) === 9007199254740990
  && a.lastIndexOf.call(p, 7, -Infinity) === -1
  && !a.includes.call(p, 7, Infinity);
