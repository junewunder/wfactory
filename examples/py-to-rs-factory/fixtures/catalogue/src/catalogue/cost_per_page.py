from catalogue.page_count import page_count
from catalogue.price_each import price_each


def cost_per_page(total: float, items: int, per_page: int) -> float:
    """Return what each page costs when the items are printed for total."""
    return price_each(total, page_count(items, per_page))
