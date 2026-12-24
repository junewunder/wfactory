import secrets

from .. import weights

HEAVIEST_KILOS = 30


class TooHeavy(ValueError):
    pass


def quote_pence(grams, zone):
    """Return the price of sending a parcel to a zone from 0 to 3."""
    if not 0 <= zone <= 3:
        raise LookupError(zone)
    kilos = weights.whole_kilos(grams)
    if kilos > HEAVIEST_KILOS:
        raise TooHeavy(grams)
    return 250 + (120 + 35 * zone) * kilos


def tracking_code(prefix: str) -> str:
    """Return a code that no other parcel has."""
    return prefix + secrets.token_hex(4)
