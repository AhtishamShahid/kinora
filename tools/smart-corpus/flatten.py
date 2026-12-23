"""Tailwind 4 output as flat, plain rules, for engines without @scope, nesting, @property or
physical/logical mapping. Used by `static.py --flatten` to separate missing layout features
from missing CSS syntax; run the control in parity/smart-corpus/README.md after changing it.
(Derived from the prototype behind docs/rust-alternatives.md section 1b.)
"""
import re

LOGICAL = {
    "padding-inline": ("padding-left", "padding-right"), "padding-block": ("padding-top", "padding-bottom"),
    "margin-inline": ("margin-left", "margin-right"), "margin-block": ("margin-top", "margin-bottom"),
    "margin-block-start": ("margin-top",), "margin-block-end": ("margin-bottom",),
    "inset-inline": ("left", "right"), "inset-block": ("top", "bottom"),
}
UNIT = r"(rem|px|em|%|deg)"


def split(s):
    """Top-level statements of a CSS block: (prelude, body) for rules, (text, None) for declarations."""
    out, buf, i = [], "", 0

    def close(j, a, b):
        depth = 1
        while depth:
            depth += (s[j] == a) - (s[j] == b)
            j += 1
        return j

    while i < len(s):
        c = s[i]
        if c == "\\":
            buf, i = buf + s[i:i + 2], i + 2
        elif c in "\"'":
            j = s.index(c, i + 1) + 1
            buf, i = buf + s[i:j], j
        elif c == "(":
            j = close(i + 1, "(", ")")
            buf, i = buf + s[i:j], j
        elif c == ";":
            if buf.strip():
                out.append((buf.strip(), None))
            buf, i = "", i + 1
        elif c == "{":
            j = close(i + 1, "{", "}")
            out.append((buf.strip(), s[i + 1:j - 1]))
            buf, i = "", j
        else:
            buf, i = buf + c, i + 1
    if buf.strip():
        out.append((buf.strip(), None))
    return out


def reduce_calc(expr):
    """calc() of numbers and one unit; None when it does not reduce."""
    tokens = re.findall(r"\d*\.?\d+(?:rem|px|em|%|deg)?|[-+*/()]", expr)
    if re.sub(r"\s", "", expr) != "".join(tokens):
        return None
    units = {u for t in tokens for u in re.findall(UNIT + "$", t)}
    if len(units) > 1:
        return None
    try:
        v = eval("".join(re.sub(UNIT + "$", "", t) for t in tokens), {"__builtins__": {}})
    except (SyntaxError, TypeError, ZeroDivisionError):
        return None
    unit = units.pop() if units else ""
    return ("%.10g" % (v * 16) + "px") if unit == "rem" else "%.10g" % v + unit


def flatten(css):
    theme = dict(re.findall(r"^  (--[\w-]+):\s*((?:[^;])+);", css, re.M))
    banner = re.match(r"/\*!.*?\*/", css, re.S)
    css = re.sub(r"/\*.*?\*/", "", css, flags=re.S)
    initial, rules = [], []

    def value(v, local):
        for _ in range(12):
            before = v
            def var(m):
                n = m[1]
                if n in local and "var(" not in local[n]:
                    return local[n]
                return m[0] if n.startswith("--tw-") else theme.get(n, m[0])
            v = re.sub(r"var\((--[\w-]+)\)", var, v)
            v = re.sub(r"(?<![\w-])calc\(((?:[^()]|\((?:[^()]|\([^()]*\))*\))*)\)",
                       lambda m: reduce_calc(m[1].replace("calc", "")) or m[0], v)
            v = re.sub(r"(?<![\w.#-])(\d*\.?\d+)rem", lambda m: "%.6gpx" % (float(m[1]) * 16), v)
            if v == before:
                break
        return v

    def rule(selector, body):
        decls = []

        def flush():
            if not decls:
                return
            local = {"--tw-border-style": "solid"} | {d.split(":", 1)[0].strip(): d.split(":", 1)[1].strip() for d in decls if d.startswith("--")}
            out = []
            for d in decls:
                k, v = (x.strip() for x in d.split(":", 1))
                v = value(v, local)
                parts = v.split() if k in LOGICAL and len(LOGICAL[k]) == 2 and "(" not in v else [v]
                for i, p in enumerate(LOGICAL.get(k, (k,))):
                    out.append(f"{p}:{parts[min(i, len(parts) - 1)]}")
            rules.append(f"{selector}{{{';'.join(out)}}}")
            decls.clear()

        for head, inner in split(body):
            if inner is None:
                decls.append(re.sub(r"\s+", " ", head))
            elif head.startswith("@supports"):
                flush()
                rule(selector, inner)
            elif head.startswith("@"):  # hover and other media queries: not for a static page
                continue
            else:
                flush()
                rule(head.replace("&", selector) if "&" in head else f"{selector} {head}", inner)
        flush()

    def top(items):
        for head, body in items:
            if body is None:
                continue
            if head.startswith("@property"):
                m = re.search(r"initial-value:\s*([^;]+)", body)
                # Without an initial value nothing is emitted: `--x: initial` would test yet another
                # CSS feature. The control run shows what that costs (inherited --tw-leading).
                if m:
                    initial.append(f"{head.split()[1]}:{m[1].strip()}")
            elif head.startswith(("@scope", "@supports")):
                top(split(body))
            elif not head.startswith("@"):  # @layer properties only repeats @property
                rule(head, body)

    top(split(css))
    # Theme and @property defaults first: utilities override them.
    defaults = "*,::before,::after{" + ";".join(initial) + "}\n" if initial else ""
    return (banner[0] + "\n" if banner else "") + defaults + "\n".join(rules)
