started === 2 && order === "0101" && tokens[0] !== tokens[1]
  && reads[0]() === tokens[0] && reads[1]() === tokens[1]
  && reads[1] !== reads[2] && reads[2]() === tokens[1];
