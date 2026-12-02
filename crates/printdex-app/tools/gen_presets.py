#!/usr/bin/env python3
"""Generate the colour-theme presets (crates/printdex-app/src/theme/presets.rs).

Every preset comes from three numbers: a glass hue, a glass chroma and an
accent. All neutrals (glass, ink, rules, edges) are derived from the glass
hue with the same lightness ladder, so presets differ only in temperature and
accent and every one keeps the same contrast. Run:

    python3 crates/printdex-app/tools/gen_presets.py            # rewrite presets.rs
    python3 crates/printdex-app/tools/gen_presets.py --json     # print the token table as JSON
"""
import json
import math
import pathlib
import sys

ROOT = pathlib.Path(__file__).resolve().parents[3]
OUT = ROOT / "crates/printdex-app/src/theme/presets.rs"


def oklch_to_srgb(l, c, h):
    a = c * math.cos(math.radians(h))
    b = c * math.sin(math.radians(h))
    l_ = l + 0.3963377774 * a + 0.2158037573 * b
    m_ = l - 0.1055613458 * a - 0.0638541728 * b
    s_ = l - 0.0894841775 * a - 1.2914855480 * b
    lc, mc, sc = l_**3, m_**3, s_**3
    r = 4.0767416621 * lc - 3.3077115913 * mc + 0.2309699292 * sc
    g = -1.2684380046 * lc + 2.6097574011 * mc - 0.3413193965 * sc
    bl = -0.0041960863 * lc - 0.7034186147 * mc + 1.7076147010 * sc

    def enc(x):
        x = min(max(x, 0.0), 1.0)
        return 12.92 * x if x <= 0.0031308 else 1.055 * x ** (1 / 2.4) - 0.055

    return tuple(round(enc(v) * 255) for v in (r, g, bl))


def in_gamut(l, c, h):
    a = c * math.cos(math.radians(h))
    b = c * math.sin(math.radians(h))
    l_ = l + 0.3963377774 * a + 0.2158037573 * b
    m_ = l - 0.1055613458 * a - 0.0638541728 * b
    s_ = l - 0.0894841775 * a - 1.2914855480 * b
    lc, mc, sc = l_**3, m_**3, s_**3
    rgb = (
        4.0767416621 * lc - 3.3077115913 * mc + 0.2309699292 * sc,
        -1.2684380046 * lc + 2.6097574011 * mc - 0.3413193965 * sc,
        -0.0041960863 * lc - 0.7034186147 * mc + 1.7076147010 * sc,
    )
    return all(-1e-4 <= v <= 1 + 1e-4 for v in rgb)


def col(l, c, h, alpha=None):
    """Hex for an OKLCH colour, chroma reduced until it fits sRGB."""
    while c > 0 and not in_gamut(l, c, h):
        c -= 0.002
    r, g, b = oklch_to_srgb(l, max(c, 0), h)
    s = f"#{r:02x}{g:02x}{b:02x}"
    if alpha is not None:
        s += f"{round(alpha * 255):02x}"
    return s


# ---------- the presets ----------
#
# glass: (hue, chroma) of the neutral tint. Chroma stays under 0.016 so the
#        chrome never competes with material colours (The Material Owns the
#        Hue Rule): a tinted theme is a temperature, not a colour.
# accent hues stay clear of every material (PETG 200, PLA 55, TPU 345,
#        natural 90 only at low chroma) and status hue (ok 150, fail 25,
#        partial 60): yellow 95, blue 255, indigo 278, violet 305, or no hue.
PRESETS = [
    {
        "key": "graphite", "variant": "Graphite", "name": "Graphite",
        "description": "Neutral smoked glass, signal-yellow accent.",
        "glass": (265, 0.006),
        # Yellow is the one accent whose dark wash turns olive and whose
        # light ring cannot be bright, so it gets hand-set steps.
        "accent": {
            "light": dict(accent=(0.60, 0.13, 82), ink=(0.47, 0.105, 75),
                          soft=(0.955, 0.06, 95), primary=(0.86, 0.17, 95),
                          primary_hi=(0.82, 0.17, 92), on=(0.22, 0.05, 85)),
            "dark": dict(accent=(0.89, 0.17, 98), ink=(0.89, 0.13, 95),
                         soft=(0.31, 0.03, 92), primary=(0.89, 0.17, 98),
                         primary_hi=(0.94, 0.16, 100), on=(0.22, 0.05, 85)),
        },
    },
    {
        "key": "cobalt", "variant": "Cobalt", "name": "Cobalt",
        "description": "Cool blue-grey glass, cobalt accent.",
        "glass": (250, 0.014),
        "accent": "hue:255",
    },
    {
        "key": "iris", "variant": "Iris", "name": "Iris",
        "description": "Cool lilac-grey glass, violet accent.",
        "glass": (290, 0.012),
        "accent": "hue:300",
    },
    {
        "key": "stone", "variant": "Stone", "name": "Warm stone",
        "description": "Warm stone-grey glass, indigo accent.",
        "glass": (70, 0.010),
        "accent": "hue:278",
    },
    {
        "key": "carbon", "variant": "Carbon", "name": "Carbon",
        "description": "Pure grey glass, the accent is the ink itself.",
        "glass": (0, 0.0),
        "accent": "mono",
    },
]

# Keys of earlier presets, mapped to their closest successor.
LEGACY_KEYS = {
    "frost": "iris",
    "quartz": "stone",
    "seaglass": "cobalt",
    "resin": "stone",
    "rose": "iris",
    "glacier": "cobalt",
}


def hue_accent(h):
    return {
        "light": dict(accent=(0.53, 0.17, h), ink=(0.47, 0.16, h),
                      soft=(0.945, 0.035, h), primary=(0.53, 0.17, h),
                      primary_hi=(0.48, 0.17, h), on=(0.99, 0.0, h)),
        "dark": dict(accent=(0.76, 0.12, h), ink=(0.85, 0.08, h),
                     soft=(0.33, 0.065, h), primary=(0.76, 0.12, h),
                     primary_hi=(0.82, 0.11, h), on=(0.19, 0.05, h)),
    }


def mono_accent():
    return {
        "light": dict(accent=(0.26, 0.0, 0), ink=(0.20, 0.0, 0),
                      soft=(0.905, 0.0, 0), primary=(0.26, 0.0, 0),
                      primary_hi=(0.34, 0.0, 0), on=(0.99, 0.0, 0)),
        "dark": dict(accent=(0.93, 0.0, 0), ink=(0.97, 0.0, 0),
                     soft=(0.36, 0.0, 0), primary=(0.93, 0.0, 0),
                     primary_hi=(0.99, 0.0, 0), on=(0.18, 0.0, 0)),
    }


# Lightness ladder shared by every preset: (L, chroma factor, glass alpha).
LADDER = {
    "light": {
        "ground": (0.966, 0.6, 0.86),
        "surface": (0.995, 0.25, 0.75),
        "tray": (0.947, 0.8, 0.70),
        "rail": (0.935, 1.0, 0.82),
        "rail_hi": (0.985, 0.35, 0.65),
    },
    "dark": {
        "ground": (0.196, 1.0, 0.84),
        "surface": (0.240, 1.1, None),  # glass: (0.293, 0.62) below
        "tray": (0.272, 1.1, None),  # glass: (0.332, 0.60)
        "rail": (0.173, 1.0, 0.82),
        "rail_hi": (0.240, 1.2, None),  # glass: white at 0.09
    },
}


def glass_set(mode, h, c, solid):
    out = {}
    for k, (l, f, a) in LADDER[mode].items():
        cc = c * f
        if solid:
            out[k] = col(l, cc, h)
        elif mode == "dark" and k == "surface":
            out[k] = col(0.293, cc * 1.3, h, 0.62)
        elif mode == "dark" and k == "tray":
            out[k] = col(0.332, cc * 1.3, h, 0.60)
        elif mode == "dark" and k == "rail_hi":
            out[k] = "#ffffff17"
        else:
            out[k] = col(l, cc, h, a)
    return out


def neutral(mode, h, c):
    ic = min(c * 2.2, 0.024)  # inks lean the same way as the glass, a bit more
    if mode == "light":
        ink = (0.23, ic, h)
        return {
            "edge": col(0.895, c * 1.2, h),
            "rail_rule": "#ffffff80",
            "ink": col(*ink),
            "ink_2": col(0.43, ic, h),
            "ink_3": col(0.52, ic, h),
            "rule": col(0.25, ic * 1.3, h, 0.12),
            "rule_soft": col(0.25, ic * 1.3, h, 0.06),
            "on_rail": col(0.20, ic, h),
            "on_rail_2": col(0.38, ic, h),
        }
    return {
        "edge": col(0.31, c * 1.6, h),
        "rail_rule": "#ffffff14",
        "ink": col(0.95, c * 1.2, h),
        "ink_2": col(0.80, c * 1.8, h),
        "ink_3": col(0.70, c * 1.8, h),
        "rule": col(0.95, c, h, 0.10),
        "rule_soft": col(0.95, c, h, 0.06),
        "on_rail": col(0.95, c * 1.2, h),
        "on_rail_2": col(0.78, c * 1.8, h),
    }


def accent_set(spec, mode, solid):
    a = spec[mode]
    soft = a["soft"]
    if solid:
        soft_hex = col(*soft)
    elif mode == "light":
        soft_hex = col(*soft, 0.80)
    else:
        # Over dark glass the wash is a translucent version of a slightly
        # lighter step, so it lands at the solid colour over the pane.
        soft_hex = col(soft[0] + 0.05, soft[1] * 1.25, soft[2], 0.62)
    return {
        "accent": col(*a["accent"]),
        "accent_soft": soft_hex,
        "accent_ink": col(*a["ink"]),
        "primary": col(*a["primary"]),
        "primary_hi": col(*a["primary_hi"]),
        "on_primary": col(*a["on"]),
    }


def build():
    themes = []
    for p in PRESETS:
        h, c = p["glass"]
        spec = p["accent"]
        if spec == "mono":
            spec = mono_accent()
        elif isinstance(spec, str):
            spec = hue_accent(float(spec.split(":")[1]))
        modes = {}
        for mode in ("light", "dark"):
            modes[mode] = {
                "glass": {**glass_set(mode, h, c, False), **accent_set(spec, mode, False)},
                "solid": {**glass_set(mode, h, c, True), **accent_set(spec, mode, True)},
                "neutral": neutral(mode, h, c),
            }
        themes.append({**p, "accent": spec, "modes": modes})
    return themes


TOKENS = ["ground", "surface", "tray", "rail", "rail_hi", "accent", "accent_soft",
          "accent_ink", "primary", "primary_hi", "on_primary"]
NEUTRAL = ["edge", "rail_rule", "ink", "ink_2", "ink_3", "rule", "rule_soft",
           "on_rail", "on_rail_2"]


def rust(themes):
    lines = [
        "// @generated by tools/gen_presets.py. Do not edit; change the script and rerun it.",
        "",
        "use super::{ColorTheme, Neutral, ThemeSet, ThemeTokens, hex};",
        "",
        "/// Glass tokens, solid twins and neutrals for every colour theme, light then dark.",
        "pub(super) fn preset(theme: ColorTheme) -> (ThemeSet, ThemeSet) {",
        "    match theme {",
    ]

    def tokens(d, ind):
        out = [f"{ind}ThemeTokens {{"]
        out += [f'{ind}    {k}: hex("{d[k]}"),' for k in TOKENS]
        out.append(f"{ind}}},")
        return out

    for t in themes:
        lines.append(f"        ColorTheme::{t['variant']} => (")
        for mode in ("light", "dark"):
            m = t["modes"][mode]
            ind = "            "
            lines.append(f"{ind}ThemeSet {{")
            lines.append(f"{ind}    glass: " + tokens(m["glass"], ind + "    ")[0].strip())
            lines += tokens(m["glass"], ind + "    ")[1:]
            lines.append(f"{ind}    solid: " + tokens(m["solid"], ind + "    ")[0].strip())
            lines += tokens(m["solid"], ind + "    ")[1:]
            lines.append(f"{ind}    neutral: Neutral {{")
            lines += [f'{ind}        {k}: hex("{m["neutral"][k]}"),' for k in NEUTRAL]
            lines.append(f"{ind}    }},")
            lines.append(f"{ind}}},")
        lines.append("        ),")
    lines += ["    }", "}", ""]
    return "\n".join(lines)


if __name__ == "__main__":
    themes = build()
    if "--json" in sys.argv:
        print(json.dumps([{k: v for k, v in t.items()} for t in themes], indent=1))
    else:
        OUT.write_text(rust(themes))
        design = ROOT / ".impeccable/design.json"
        d = json.loads(design.read_text())
        d["extensions"]["colorThemes"] = {
            t["key"]: {
                "displayName": t["name"],
                "default": t["key"] == "graphite",
                "description": t["description"],
                "generator": {"glassHue": t["glass"][0], "glassChroma": t["glass"][1],
                              "accentOklch": t["accent"]},
                **{m: t["modes"][m] for m in ("light", "dark")},
            }
            for t in themes
        }
        d["extensions"]["colorThemesLegacyKeys"] = LEGACY_KEYS
        design.write_text(json.dumps(d, indent=2, ensure_ascii=False) + "\n")
        print(f"wrote {OUT} and {design}")
