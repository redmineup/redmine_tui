"""Minimal terminal screen for the stands: replays a pty byte stream (cursor moves, erase) into rows of text.
Same renderer as scripts/smoke.py."""
import re, unicodedata


def screen(out, ROWS=40, COLS=140):
    g = [[" "] * COLS for _ in range(ROWS)]
    r = c = 0
    txt = out.decode("utf-8", "replace")
    i = 0
    while i < len(txt):
        ch = txt[i]
        if ch == "\x1b" and i + 1 < len(txt) and txt[i + 1] == "[":
            j = i + 2
            while j < len(txt) and not txt[j].isalpha(): j += 1
            params, fin = txt[i + 2:j], txt[j] if j < len(txt) else ""
            if fin == "H":
                p = [x for x in re.split("[;]", params.lstrip("?")) if x != ""]
                r, c = (int(p[0]) - 1, int(p[1]) - 1) if len(p) == 2 else (0, 0)
            elif fin == "J": g = [[" "] * COLS for _ in range(ROWS)]
            elif fin == "K":
                for x in range(c, COLS): g[r][x] = " "
            i = j + 1
            continue
        if ch == "\x1b": i += 2; continue
        if ch in "\r\n": i += 1; continue
        w = 2 if unicodedata.east_asian_width(ch) in "WF" else (0 if unicodedata.combining(ch) else 1)
        if 0 <= r < ROWS and 0 <= c < COLS and w:
            g[r][c] = ch
            if w == 2 and c + 1 < COLS: g[r][c + 1] = ""
        c += w
        i += 1
    return ["".join(row) for row in g]
