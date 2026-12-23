from datetime import date


def days_since(day):
    """Return the days from an ISO date such as 2024-02-29 until today."""
    return (date.today() - date.fromisoformat(day)).days
