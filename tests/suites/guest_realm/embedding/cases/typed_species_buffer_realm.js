const other = create(), source = new Uint8Array([11]);
const proto = Object.getPrototypeOf, methods = other.Uint8Array.prototype;
const slice = methods.slice.call(source);
const mapped = methods.map.call(source, x => x + 1);
source.constructor = undefined;
const fallback = methods.slice.call(source);
proto(slice) === Uint8Array.prototype && slice[0] === 11
  && proto(slice.buffer) === ArrayBuffer.prototype
  && proto(mapped.buffer) === ArrayBuffer.prototype && mapped[0] === 12
  && proto(fallback) === other.Uint8Array.prototype
  && proto(fallback.buffer) === other.ArrayBuffer.prototype;
