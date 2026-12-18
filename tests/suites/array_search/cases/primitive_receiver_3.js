let a = [123456789123456789n, "a" + "b"];
a.includes(123456789123456788n + 1n) && a.indexOf("ab") === 1;
