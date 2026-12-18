try {
  i.toString({
    smallestUnit: "auto",
    get timeZone() {
      throw 43;
    },
  });
  false;
} catch (e) {
  e === 43;
}
