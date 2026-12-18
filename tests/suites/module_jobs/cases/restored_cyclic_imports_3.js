effects === "MRAB" && first === second && link.root === first
  && first.leaf === link && first.count === 42 && link.alias === 42
  && link.root.bump() === 43 && second.leaf.alias === 43;
