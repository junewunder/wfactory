from .rates import quotes


def _some(grams):
    if grams <= 0:
        raise ValueError("a parcel weighs something")
    return grams


def whole_kilos(grams):
    """Return the kilos a parcel is charged for, a part of one counted as one."""
    return -(-_some(grams) // 1000)


def shipping_label(grams, zone):
    """Return what is printed on a parcel, such as 3 kg, 740p."""
    return str(whole_kilos(grams)) + " kg, " + str(quotes.quote_pence(grams, zone)) + "p"


def is_light(grams: int, limit: int | None) -> bool:
    """Return whether a parcel stays under a limit, or under a kilo without one."""
    return grams < (1000 if limit is None else limit)
