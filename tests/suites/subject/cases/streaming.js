print();
print("a", {
  toString() {
    print("b");
    return "c";
  },
});
print("d", Symbol());
