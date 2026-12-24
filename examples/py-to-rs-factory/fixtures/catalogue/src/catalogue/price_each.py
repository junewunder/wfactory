def price_each(total: float, count: int) -> float:
    """Return what one of count things costs, to two decimal places."""
    return round(total / count, 2)
