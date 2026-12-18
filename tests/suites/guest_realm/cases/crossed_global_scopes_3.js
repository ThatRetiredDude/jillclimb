r.exec("let n = 2; var m = 3;");
typeof m === "undefined" && g.m === 3 && n === 1;
