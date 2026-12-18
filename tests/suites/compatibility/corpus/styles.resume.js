// Both cursor offsets and the non-default option tags must round trip.
options() === expected && letters.next().value.segment === "b"
  && letters.next().done
  && sentences.next().value.segment === "Bye." && sentences.next().done;
