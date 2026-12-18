import { value, bump } from "1";
globalThis.first = import.meta;
globalThis.read = () => value;
{
  let x = await value;
  if (x !== 40 || first !== import.meta) throw 1;
  bump();
  if (await value !== 41) throw 2;
  bump();
}
({
  get then() {
    throw "not a returned thenable";
  },
});
