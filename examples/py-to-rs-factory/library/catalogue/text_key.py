def text_key(text):
    """Return the text in lower case with only its letters and digits."""
    return "".join(letter for letter in text.lower() if letter.isalnum())
