let calls = 0;
const locales = {
  length: 1,
  get 0() {
    ++calls;
    return "tr";
  },
};
const marks = "\u0323".repeat(8192);
const input = "I" + marks + "\u0307", expected = "i" + marks;
