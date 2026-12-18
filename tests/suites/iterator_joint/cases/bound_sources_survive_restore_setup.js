const key = "a\uD800z", state = { [key]: 0 };
const advance = function(k, d) {
  return { value: this[k] += d };
}.bind(state, key, 3);
const empty = Iterator.zip([]);
const zip = Iterator.zip([{ next: advance }, [4, 5]]);
const next = zip.next.bind(zip);
const first = next().value;
first[0] === 3 && first[1] === 4 && state[key] === 3;
