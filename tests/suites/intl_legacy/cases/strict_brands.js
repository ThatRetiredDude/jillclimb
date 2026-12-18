function check(ctor) {
  var wrapper = Object.create(ctor.prototype);
  ctor.call(wrapper, "en");
  var key = Object.getOwnPropertySymbols(wrapper)[0];
  var foreign = Object.create(ctor.prototype);
  Object.defineProperty(foreign, key, { value: wrapper });
  var poison = {
      valueOf() {
        throw 9;
      },
    },
    count = 0;
  try {
    wrapper.formatToParts(poison);
  } catch (e) {
    if (e instanceof TypeError) count++;
  }
  try {
    wrapper.formatRange(poison, poison);
  } catch (e) {
    if (e instanceof TypeError) count++;
  }
  try {
    wrapper.formatRangeToParts(poison, poison);
  } catch (e) {
    if (e instanceof TypeError) count++;
  }
  try {
    foreign.format;
  } catch (e) {
    if (e instanceof TypeError) count++;
  }
  return count === 4 && wrapper.resolvedOptions().locale === "en";
}
check(Intl.DateTimeFormat) && check(Intl.NumberFormat);
