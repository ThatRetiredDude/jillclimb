load().catch(e => failed = e instanceof SyntaxError && e.message === 'loader rejected module "other"');
