let calls = 0, reads = 0;
const groups = {
  get word() {
    return ++reads;
  },
};
const hit = { 0: "x", length: 1, index: 0, groups };
const rx = /x/g;
rx.exec = () => ++calls <= 3 ? hit : null;
const prefix = "a".repeat(4160), suffix = "$<" + "b".repeat(4700);
const template = prefix + "$<word>$<word>" + suffix;
const expected = prefix + "12" + suffix + "y";
