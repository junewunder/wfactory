def page_count(items: int, per_page: int) -> int:
    """Return how many pages hold the items, the last one perhaps part full."""
    return (items + per_page - 1) // per_page
