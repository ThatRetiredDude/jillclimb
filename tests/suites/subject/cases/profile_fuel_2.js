const a = "x".repeat(300000), b = a + "b";
for (let i = 0; i < 200; ++i) if (!(a < b)) throw 1;
3;
