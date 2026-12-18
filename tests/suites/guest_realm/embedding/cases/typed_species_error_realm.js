const other = create(), source = new other.Uint8Array(2);
let error;
source.constructor = {
  get [Symbol.species]() {
    source.buffer.transfer();
    return other.Uint8Array;
  },
};
try {
  Uint8Array.prototype.subarray.call(source, 1);
} catch (e) {
  error = e;
}
Object.getPrototypeOf(error) === other.TypeError.prototype;
