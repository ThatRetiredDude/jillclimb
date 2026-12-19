const n = 128;
let chain = null;
for (let i = 0; i < n; ++i) chain = Object.create(chain);
const input = Object.create(chain);
input[Symbol.iterator] = function() {
  return this;
};
input.next = function() {
  return { done: false, value: 1 };
};
const zip = Iterator.zip(Array(n).fill(input));
