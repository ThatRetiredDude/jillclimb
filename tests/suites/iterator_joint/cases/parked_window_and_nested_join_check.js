const sep = {
  toString() {
    return Iterator.concat([";"]).join("");
  },
};
const text = derived.join(sep);
text === "1,7;-1,11" && first.toString() === "0,5"
  && reads === 6 && closed === 1 && gen.next().done && zipped.next().done;
