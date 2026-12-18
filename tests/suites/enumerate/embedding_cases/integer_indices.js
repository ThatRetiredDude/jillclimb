let a = new Int16Array(2), names = "";
a.tag = 7;
a[Symbol()] = 3;
for (let k in a) names += k + " ";
names === "0 1 tag ";
