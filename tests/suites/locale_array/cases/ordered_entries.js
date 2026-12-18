let s = "";
const list = {
  get length() {
    s += "L";
    return {
      valueOf() {
        s += "v";
        return 4;
      },
    };
  },
  get 0() {
    s += "a";
    list[2] = "IN";
    return {
      toString() {
        s += "t";
        return "IW";
      },
    };
  },
  get 3() {
    s += "d";
    return "id";
  },
};
Object.setPrototypeOf(list, {
  get 1() {
    s += "b";
    return "he";
  },
});
const a = Intl.getCanonicalLocales(list);
s === "Lvatbd" && a.join() === "he,id"
  && Intl.getCanonicalLocales().length === 0
  && Intl.getCanonicalLocales("EN-U-KN-TRUE")[0] === "en-u-kn";
