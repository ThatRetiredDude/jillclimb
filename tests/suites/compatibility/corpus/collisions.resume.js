// Both the colliding prefixes and the fresh suffix must still be searchable.
text === prefix(512) && text.slice(0, 510) === prefix(255)
  && tail === text + "!" && tail.slice(-3) === step + "!";
