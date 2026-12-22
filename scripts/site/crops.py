"""Pixel bounds for finished work inside real 1440 × 900 app captures."""

# Arabic left, English left, top, width, height. Keep the complete page,
# populated cells, slide or diagram, excluding the surrounding tool panels.
DETAIL = {
    "Nosos": (329, 311, 108, 800, 720),
    "Jadawel": (244, 272, 119, 636, 298),
    "Shara2e7": (16, 288, 150, 1136, 658),
    "Rosoom": (252, 280, 112, 906, 672),
    "Wathaeq": (155, 409, 84, 876, 766),
}

# At desktop width fill the hero with the report heading and opening paragraphs.
# On a phone keep the heading at the reading edge, without shrinking the page.
HERO = (350, 330, 0, 760, 504)
PHONE = (626, 342, 0, 464, 238)


def bounds(app, lang, kind):
    spec = {"hero": HERO, "extra": PHONE, "detail": DETAIL[app]}[kind]
    ar, en, top, width, height = spec
    return (ar if lang == "ar" else en), top, width, height
