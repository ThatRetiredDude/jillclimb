var F = Intl.RelativeTimeFormat, t = new F();
var hook = {
  valueOf() {
    throw false;
  },
  toString() {
    throw true;
  },
};
