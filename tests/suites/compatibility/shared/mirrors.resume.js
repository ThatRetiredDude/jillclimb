// Publishing transfers the guest write exactly once and leaves both views intact.
publish(clean.buffer, dirty.buffer) === 42
  && publish(clean.buffer, dirty.buffer) === 0
  && intact() && clean.join() === "1,2,3,4" && dirty.join() === "1,2,3,42";
