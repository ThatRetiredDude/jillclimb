let prefix = "function f(){/*";
let text = prefix + "x".repeat(255 - prefix.length) + "\ud800\u{f0000}*/}";
eval("(" + text + ")").toString() === text;
