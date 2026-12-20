effects === 0 && a instanceof SyntaxError && b instanceof SyntaxError
  && a.message === 'loader rejected module "absent"'
  && b.message === 'missing export "missing" from "leaf"';
