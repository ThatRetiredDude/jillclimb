"""Expected failures within each pinned suite.

Use ["*"] for the complete pinned inventory and "!id" for passing exceptions.
Without "*", list exact failing IDs. An empty list requires all cases to pass.
"""

KNOWN_FAILURES = {
    "json": ["*"],
    "normalization": ["*"],
    "parser": ["*"],
    "promises": ["*"],
    "segmentation": ["*"],
    "test262": ["*"],
}
