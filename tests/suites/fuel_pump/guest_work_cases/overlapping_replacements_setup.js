let calls = 0, reads = 0;
const hit = {
  0: "x",
  length: 1,
  get index() {
    ++reads;
    return 0;
  },
};
const rx = /x/g;
rx.exec = () => ++calls <= 64 ? hit : null;
const template = "a".repeat(1024) + "$&";
