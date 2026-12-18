g.eval("n += m") === 5 && g.Function("return n")() === 5 && n === 1;
