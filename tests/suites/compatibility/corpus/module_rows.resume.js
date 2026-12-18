// The aliases and the closure must still refer to one mutable cell.
saved.read() === 39 && saved.step() === 42 && saved.read() === 42;
