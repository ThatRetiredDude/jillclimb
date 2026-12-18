export let value = 41;
next = step;
read = () => value;
export function step() {
  return ++value;
}
