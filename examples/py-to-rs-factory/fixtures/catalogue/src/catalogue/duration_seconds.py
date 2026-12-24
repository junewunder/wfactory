import re

PARTS = re.compile(r"(?:([0-9]{1,9})h)?(?:([0-9]{1,9})m)?(?:([0-9]{1,9})s)?")


def duration_seconds(text: str) -> int:
    """Return the seconds in a duration such as 1h30m or 45s."""
    written = text.strip()
    parts = PARTS.fullmatch(written)
    if not written or parts is None:
        raise ValueError(f"not a duration: {text!r}")
    hours, minutes, seconds = (int(part or 0) for part in parts.groups())
    return hours * 3600 + minutes * 60 + seconds
