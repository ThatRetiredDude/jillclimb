// Converting the whole match after a getter must resume the same scan.
let calls = 0;
const pattern = /b/g;
pattern.exec = () => {
  if (++calls > 1) return null;
  return {
    get 0() {
      return {
        toString() {
          return "b";
        },
      };
    },
  };
};
"b".match(pattern)[0] === "b" && calls === 2;
