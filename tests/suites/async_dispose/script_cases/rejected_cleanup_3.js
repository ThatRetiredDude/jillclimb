error instanceof SuppressedError && error.error === 1
  && error.suppressed instanceof SuppressedError
  && error.suppressed.error === x && error.suppressed.suppressed === undefined;
