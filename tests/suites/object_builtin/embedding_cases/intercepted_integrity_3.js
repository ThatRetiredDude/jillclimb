let log = "",
  p = new Proxy(
    {},
    {
      preventExtensions() {
        log += "P";
        return false;
      },
      ownKeys() {
        throw 1;
      },
    },
  );
try {
  Object.seal(p);
} catch (e) {
  if (e instanceof TypeError) log += "T";
}
log === "PT" && Object.isExtensible(p);
