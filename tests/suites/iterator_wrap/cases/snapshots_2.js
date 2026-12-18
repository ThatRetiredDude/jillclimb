let rejected = false;
try {
  blocked.next();
} catch (error) {
  rejected = error instanceof TypeError;
}
rejected && alias === w && alias.next().value === 2
  && w.next().value === 3 && broken.next().value === 4;
