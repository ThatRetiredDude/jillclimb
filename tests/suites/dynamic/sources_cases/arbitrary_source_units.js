let scalar = "\u{F0000}", high = "\uD800", low = "\uDFFF";
let text = "function f(){return '" + scalar + high + "\\u{F0000}' }";
let saved = eval("(" + text + ")");
let make = Function("return String.raw`" + low + "\\uD800`");
let re = eval("/[" + high + "-\\uDFFF]/u");
let escaped = eval("'\\" + low + "'");
