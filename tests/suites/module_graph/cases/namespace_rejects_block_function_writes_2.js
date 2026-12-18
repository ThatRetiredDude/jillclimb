if (!delete globalThis.alias || !delete globalThis.extra) throw 1;
{
  function alias() {}
  function extra() {}
}
!Object.hasOwn(globalThis, "alias") && !Object.hasOwn(globalThis, "extra")
  && globalThis.alias === 42;
