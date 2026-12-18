a.args[0] = 1;
a.args[1] = 2;
b.args[0] = 3;
a.read() === "17|2" && b.read() === "3|17";
