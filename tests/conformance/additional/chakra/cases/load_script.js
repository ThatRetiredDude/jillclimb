WScript.LoadScript = function(source, mode) {
  if (typeof source !== "string" || mode !== "samethread")
    throw new TypeError();
  const child = $newRealm();
  if (child === globalThis || child.Array === Array) throw new Error();
  child.$evalScript(source);
  return child;
};
