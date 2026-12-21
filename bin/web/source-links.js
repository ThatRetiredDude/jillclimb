import { transform } from "./jsx.js?v=BUILD";

const cache = new WeakMap();

function compiled(turn) {
  if (cache.has(turn)) return cache.get(turn);
  let result;
  try {
    const slices = [];
    const script = turn.jsx
      ? transform(
        turn.source,
        (offset, start, end) => slices.push({ offset, start, end }),
      )
      : turn.source;
    // Copying a JS string into Wasm replaces lone surrogates, preserving
    // its UTF-16 length. Compare what actually reached the guest compiler.
    result = { script: script.toWellFormed(), slices };
  } catch {
    // A cell from an older transform might no longer parse.
  }
  cache.set(turn, result);
  return result;
}

function original(slices, i) {
  if (!slices.length) return i;
  for (const { offset, start, end } of slices) {
    if (offset <= i && i <= offset + end - start) return start + i - offset;
  }
}

// Identify the complete script retained by the closure. Names can change,
// siblings can define the same function, and even different JSX can compile
// to identical JS. A rerun of the same source still proves the spelling,
// even when it doesn't prove which submission created this closure.
function definitions(history, cell, scripts) {
  const wanted = new Set(scripts);
  const found = new Map();
  if (!wanted.size) return found;
  for (; cell != null; cell = history[cell].parent) {
    const entry = compiled(history[cell]);
    if (!entry) return new Map();
    if (!wanted.has(entry.script)) continue;
    const match = found.get(entry.script);
    if (match === undefined)
      found.set(entry.script, { cell, slices: entry.slices });
    else if (match && history[match.cell].source === history[cell].source)
      match.ambiguous = true;
    else found.set(entry.script, null);
  }
  return found;
}

export function linkSources(history, index) {
  const variables = history[index].variables;
  const scripts = variables?.scripts;
  if (!scripts) return;
  const matches = definitions(history, index, scripts);
  delete variables.scripts;
  variables.linked = true;
  for (const item of variables.items) {
    const range = item.generated;
    if (!range) continue;
    delete item.generated;
    const match = matches.get(scripts[range.script]);
    if (!match) continue;
    const start = original(match.slices, range.start);
    const end = original(match.slices, range.end);
    if (start < end) {
      item.definition = { cell: match.cell, start, end };
      if (match.ambiguous) item.definition.ambiguous = true;
    }
  }
}
