import { inner } from "./2.mjs";
export function* wrap(n) {
  try {
    return yield* inner(n);
  } finally {
    log += "O";
  }
}
