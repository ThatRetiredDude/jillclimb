let a = new Uint16Array([17]);
a["00"] = 99;
!(delete a[0]) && a[0] === 17 && delete a["-0"] && delete a["00"]
  && a["00"] === undefined;
