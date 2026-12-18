const child = WScript.LoadScript(
  "'use strict'; let x = 6; var y = 7;",
  "samethread",
);
WScript.Echo(child.eval("x * y"), child.y, typeof x, typeof y);
const other = WScript.LoadScript("", "samethread");
WScript.Echo(other.Array !== child.Array, other.eval("typeof x"));
try {
  WScript.LoadScript("", "otherthread");
} catch (e) {
  WScript.Echo(e instanceof TypeError);
}
