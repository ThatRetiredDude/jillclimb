const b = new Benchmark();
b.runIteration(0);
let node = b.graph.grid[123][321];
for (let g = 446; g > 0; --g) {
  const parent = node.parent;
  if (
    node.g !== g || node.isWall()
    || Math.abs(node.x - parent.x) + Math.abs(node.y - parent.y) !== 1
  ) throw 1;
  node = parent;
}
node === b.graph.grid[0][0];
