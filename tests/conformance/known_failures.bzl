"""Expected failures within each pinned suite.

With "*", prefix IDs that should pass with "!". Otherwise list exact bug IDs.
An empty list permits no XFAILs. Declare reviewed exceptions with reasons in
the suite rule. Proposals have a separate inventory.
"""

KNOWN_FAILURES = {
    "json": [],
    "normalization": [],
    "parser": [],
    "promises": [],
    "segmentation": [],
    "test262": [],
}
