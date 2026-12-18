var a = new Uint8Array(2);
a[-0] = 259;
a["-0"] = 17;
a["00"] = 99;
a[0] === 3 && a["-0"] === undefined && a["00"] === 99;
