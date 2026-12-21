// Favor a pane a little wider than it is tall, leaving room for code
// and side-by-side controls across all three views.
const preferredAspect = 4 / 3;

export function tileBranches(tips, width, height, minWidth, minHeight) {
  const n = tips.length;
  if (!n) return { columns: 0, rows: 0, tiles: [] };

  width = Math.max(1, width);
  const across = Math.min(n, Math.max(1, Math.floor(width / minWidth)));
  // Beyond one viewport, scroll just enough to keep each pane usable.
  height = Math.max(height, Math.ceil(n / across) * minHeight);

  let best, ranked, lowest = Infinity;
  for (let columns = 1; columns <= across; columns++) {
    const rows = Math.ceil(n / columns);
    if (rows * minHeight > height || Math.ceil(n / rows) !== columns) continue;
    const aspect = (width / columns) / (height / rows) / preferredAspect;
    const widen = aspect <= 1;
    const spares = columns * rows - n;
    let tiles;
    if (spares > 1) {
      ranked ??= Array.from(tips.keys()).sort((i, j) =>
        deepestFirst(tips[i], tips[j])
      );
      const large = new Map(ranked.slice(0, spares).map(i => [i, rows]));
      // A vertical span can leave an isolated cell farther down.
      // Try both orientations before giving up a preferred pane.
      tiles = pack(large, columns, rows, widen)
        ?? pack(large, columns, rows, !widen);
    }
    if (!tiles) {
      const large = deepestPerBand(tips, spares, columns, rows);
      tiles = pack(large, columns, rows, widen);
    }
    // Penalize a pane that's twice as wide or tall equally.
    let cost = 0;
    for (const t of tiles)
      cost += Math.log2(aspect * t.columnSpan / t.rowSpan) ** 2;
    if (cost <= lowest) {
      lowest = cost;
      best = { columns, rows, tiles };
    }
  }
  return best;
}

function deepestFirst(a, b) {
  return b.forkDepth - a.forkDepth || b.depth - a.depth;
}

function deepestPerBand(tips, spares, columns, rows) {
  // There are fewer spares than rows. With one spare per band,
  // its deepest pane always has room to grow right or down.
  const large = new Map();
  let start = 0;
  for (let band = 1; band <= spares; band++) {
    const bottom = Math.ceil(rows * band / spares);
    const end = bottom * columns - band; // One fewer tip per band.
    let deepest = start;
    for (let i = start + 1; i < end; i++)
      if (deepestFirst(tips[i], tips[deepest]) < 0) deepest = i;
    large.set(deepest, bottom);
    start = end;
  }
  return large;
}

// Each large pane may grow as far as its band's bottom row.
function pack(large, columns, rows, widen) {
  const tiles = [];
  const covered = new Set();
  for (let cell = 0; cell < columns * rows; cell++) {
    if (covered.has(cell)) continue;
    const row = Math.floor(cell / columns), column = cell % columns;
    const tile = { row, column, rowSpan: 1, columnSpan: 1 };
    const bottom = large.get(tiles.length);
    if (bottom !== undefined) {
      const right = column + 1 < columns && !covered.has(cell + 1);
      const down = row + 1 < bottom;
      if (right && (widen || !down)) {
        tile.columnSpan = 2;
        covered.add(cell + 1);
      } else if (down) {
        tile.rowSpan = 2;
        covered.add(cell + columns);
      } else {
        return;
      }
    }
    tiles.push(tile);
  }
  return tiles;
}
