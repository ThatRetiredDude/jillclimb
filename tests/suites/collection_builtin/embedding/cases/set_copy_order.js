function exercise(method) {
  let a = new Set([1]),
    b = {
      size: 0,
      has() {},
      keys() {
        a.add(2);
        return {
          get next() {
            a.add(3);
            return () => {
              a.add(4);
              return { done: true };
            };
          },
        };
      },
    };
  let result = a[method](b);
  return a.has(4) && Array.from(result).join(",");
}
exercise("union") === "1,2,3" && exercise("symmetricDifference") === "1,2,3"
  && exercise("difference") === "1";
