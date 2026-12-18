export function current() {
  return import.meta;
}
if (first === import.meta || current() !== import.meta) throw 1;
if (Object.getPrototypeOf(import.meta) !== null) throw 2;
if (!Object.isExtensible(import.meta)) throw 3;
if (Reflect.ownKeys(import.meta).length !== 0) throw 4;
first = import.meta;
getMeta = current;
import.meta.answer = 42;
