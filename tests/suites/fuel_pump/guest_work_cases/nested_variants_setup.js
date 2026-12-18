let reads = 0;
const v = "abcde-"
  + Array.from({ length: 96 }, (_, i) => 10000 + i).reverse().join("-");
const options = {
  get variants() {
    reads++;
    return v;
  },
};
const names = new Intl.DisplayNames("en", { type: "language" });
