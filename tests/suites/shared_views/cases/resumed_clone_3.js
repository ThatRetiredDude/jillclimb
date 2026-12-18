var all = new Uint8Array(a, 0, 5);
var previous = all.toHex();
all[0] = 7;
all[4] = 9;
previous === "0102030000";
