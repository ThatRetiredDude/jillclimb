const Type = TypeError, convert = Array.prototype.toLocaleString;
const locale = new Proxy(
  {},
  {
    get() {
      throw 1;
    },
  },
);
TypeError = null;
for (const receiver of [null, undefined]) {
  try {
    convert.call(receiver, locale);
    throw 2;
  } catch (e) {
    if (
      !(e instanceof Type) || !e.message.includes("'this' is null or undefined")
    )
      throw e;
  }
}
true;
