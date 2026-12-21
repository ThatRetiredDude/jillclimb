// The renderer, including the signature of ui.click, lives in each image.
export const windowVersion = 3;

// Reuse old previews when adding source links wouldn't change a row.
export function inspectionCurrent({ variables }) {
  return variables?.version === 2
    && (variables.linked || !variables.items.some(v => v.kind === "function"));
}

// Counters near the start of each image change on every turn. The code
// that follows (including React) is often identical to the first image.
// Only share bytes we compared, and never chain deltas through the history.
const prefix = 256;
const maxSnapshot = 16 * 1024 * 1024;

export function pack(bytes, first) {
  if (first) {
    const limit = Math.min(first.length, bytes.length);
    let end = prefix;
    while (end < limit && first[end] === bytes[end]) end++;
    if (end > prefix) {
      return {
        snapshot: new Blob([bytes.subarray(0, prefix), bytes.subarray(end)]),
        shared: end - prefix,
      };
    }
  }
  return { snapshot: new Blob([bytes]) };
}

export async function unpack({ snapshot, shared = 0 }, first) {
  if (
    !(snapshot instanceof Blob) || !Number.isSafeInteger(shared) || shared < 0
    || shared > maxSnapshot - snapshot.size
    || (shared
      && (!first || snapshot.size < prefix || prefix + shared > first.length))
  ) {
    throw new Error("cannot restore this checkpoint");
  }
  const bytes = new Uint8Array(await snapshot.arrayBuffer());
  if (!shared) return bytes;
  const image = new Uint8Array(snapshot.size + shared);
  image.set(bytes.subarray(0, prefix));
  image.set(first.subarray(prefix, prefix + shared), prefix);
  image.set(bytes.subarray(prefix), prefix + shared);
  return image;
}
