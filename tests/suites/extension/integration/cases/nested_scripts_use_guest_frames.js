let n = 128;
let body = "n===0 ? 42 : (--n, script(body))";
script(body);
