#!/usr/bin/env python3
"""Generate app/text_unicode_tests.blood: Python-produced expectations for app.text.

Python's unicodedata is Unicode 15.1.0 here; the committed arrays are static test data.
"""
import random
import unicodedata as ud
from pathlib import Path

VERSION = ud.unidata_version


def blood_str(s):
    out = ['"']
    for ch in s:
        cp = ord(ch)
        if ch == '"':
            out.append('\\"')
        elif ch == '\\':
            out.append('\\\\')
        elif ch == '\n':
            out.append('\\n')
        elif ch == '\t':
            out.append('\\t')
        elif ch == '\r':
            out.append('\\r')
        elif ch == '$' or cp < 0x20 or cp >= 0x7F:
            out.append(f'\\u{{{cp:04X}}}')
        else:
            out.append(ch)
    out.append('"')
    return ''.join(out)


def full_decomp_len(ch):
    return len(ud.normalize('NFD', ch))


def main():
    norm = []
    seen = set()

    def add_norm(s):
        if s not in seen:
            seen.add(s)
            norm.append(s)

    fixed_norm = [
        "", "plain ascii", "Hello, world!", "e\u0301", "\u00e9", "E\u0301", "\u00c9",
        "a\u0301\u0323", "a\u0323\u0301", "\u1ea1\u0301", "\u1ead",
        "\u00c5", "A\u030a", "\u212b", "\u0391\u0301", "\u03ac",
        "\u03ff", "\u1f88", "\u1fbc", "\u1fa7", "\u1f80",
        "\uf900", "\ufa10", "\u2f800", "\u2126", "\u212a", "\u212b",
        "\u0344", "\u0340", "\u0341", "\u0958", "\u09dc", "\u0a33",
        "\u09cb", "\u09cc", "\u0b47\u0b3e", "\u0b4b\u0b3e",
        "\uac00", "\uac01", "\ud7a3", "\u1100\u1161", "\u1100\u1161\u11a8",
        "\u1100\u1161\u11a8\u11a8", "\u1112\u1175", "\u1112\u1173\u11af",
        "\u3131\u314f", "\u3260", "\u3200", "日本語", "カタカナ", "ひらがな",
        "\u0928\u093f", "\u0928\u093f\u093c", "\u0928\u093c\u093f", "\u0958",
        "\u0301", "\u0301a", "\u0301\u0300a", "a\u0301\u0301",
        "a\u0315\u0300", "a\u0300\u0315", "a\u05b0\u05b1",
        "\u0f73", "\u0f71\u0f72", "\u0f71\u0f72\u0f74",
        "\u1e0a\u0323", "D\u0323\u0307", "\u1e0c\u0307",
        "x\u0302\u0323\u0301", "o\u0302\u0323\u0301",
        "A\u030a\u0301", "a\u0308\u0304",
        "\U0001f600", "\U0001f469\u200d\U0001f4bb", "e\u0301\U0001f600",
        "\u0308\u0301", "Z\u0307", "\ufb01", "\u2160", "\u24b6",
        "\u1f600\u0301", "\u1f600\u0301\u0323",
    ]
    for s in fixed_norm:
        add_norm(s)

    decomp_cps = []
    for cp in range(0x110000):
        if 0xD800 <= cp <= 0xDFFF:
            continue
        d = ud.decomposition(chr(cp))
        if d and not d.startswith('<'):
            decomp_cps.append(cp)

    # Deepest decompositions (length 4) and a spread of every canonical decomposition.
    deep = [chr(cp) for cp in decomp_cps if full_decomp_len(chr(cp)) == 4]
    for s in deep:
        add_norm(s)
    for length in (1, 2, 3):
        pool = [cp for cp in decomp_cps if full_decomp_len(chr(cp)) == length]
        step = max(1, len(pool) // 35)
        for cp in pool[::step]:
            add_norm(chr(cp))
    # Hangul syllables around boundaries and some interiors.
    for cp in list(range(0xAC00, 0xAC00 + 28 * 3)) + [0xAC1C, 0xB098, 0xD7A3]:
        add_norm(chr(cp))
        add_norm(ud.normalize('NFD', chr(cp)))

    rng = random.Random(20261222)
    pool = [chr(c) for c in [
        0x41, 0x61, 0x45, 0x65, 0x49, 0x69, 0x4f, 0x6f, 0x55, 0x75,
        0x300, 0x301, 0x302, 0x303, 0x304, 0x306, 0x307, 0x308, 0x30a, 0x30c,
        0x313, 0x314, 0x315, 0x31b, 0x323, 0x324, 0x327, 0x328, 0x331, 0x345,
        0x1100, 0x1161, 0x11a8, 0xac00, 0xac01, 0x03b1, 0x03c9, 0x0391,
        0x05b0, 0x05b1, 0x05b4, 0x05c1, 0x0f71, 0x0f72, 0x0f74, 0x212b,
        0x2126, 0xf900, 0x09c7, 0x09be, 0x09cb, 0x200d, 0xfe0f, 0x1f600,
    ]]
    while len(norm) < 270:
        n = rng.randint(1, 8)
        s = ''.join(rng.choice(pool) for _ in range(n))
        add_norm(s)

    norm = norm[:270]

    fold = []
    seen_fold = set()

    def add_fold(s):
        if s not in seen_fold:
            seen_fold.add(s)
            fold.append(s)

    fixed_fold = [
        "", "ABCDEFGHIJKLMNOPQRSTUVWXYZ", "Hello, World!", "ABCxyz123",
        "\u0130", "I\u0307", "i\u0307", "\u00df", "\u1e9e", "STRA\u00dfE",
        "\u01c5", "\u01c4", "\u01c6", "\u01f2", "\u1f88", "\u1f80", "\u1fbc",
        "A\u0130B", "\u0130\u0130", "\u039f\u0394\u039f\u03a3", "\u03a3",
        "\u0391\u03a3", "\u0391\u03a3\u0391", "\u03a3\u03a3", "\u03a3\u03a3\u03a3",
        "\u03a3.", "\u0391.\u03a3", "\u0391\u03a3'", "\u0391\u03a3'\u03a3",
        "\u0391\u0301\u03a3", "\u0391\u03a3\u0301", "\u03a3\u0301\u0391",
        "\u0391\u03a3\u200d", "\u0391\u200d\u03a3", "\u0345\u03a3", "\u0391\u0345\u03a3",
        "\u0391\u03a3\u0345", "\u02b0\u03a3", "\u0391\u02b0\u03a3", "\u0391\u03a3\u02b0",
        "\u0391\u03a3\u02b0A", "\u2160\u03a3", "\u24b6\u03a3", "\u00aa\u03a3",
        "Hello, \u1e9e\u0130\u03a3\u039f\u0394\u039f\u03a3!",
        "日本語", "\U0001f600", "\u0301", "\u0308a", "\u00a0",
        "\u0130\u0301", "\u00c9\u00c8\u00ca", "\u0410\u0411\u0412",
        "A\u0301B", "\uff21\uff22\uff23",
    ]
    for s in fixed_fold:
        add_fold(s)

    lower_cps = [cp for cp in range(0x110000) if not 0xD800 <= cp <= 0xDFFF
                 and chr(cp).lower() != chr(cp)]
    for cp in lower_cps[::7]:
        add_fold(chr(cp))
    # All astral and multi-char lowercase mappings.
    for cp in lower_cps:
        if cp > 0xFFFF or len(chr(cp).lower()) > 1:
            add_fold(chr(cp))
    # Upper case expansions too, since `upper` is tested from the same inputs.
    upper_multi = [cp for cp in range(0x110000) if not 0xD800 <= cp <= 0xDFFF
                   and len(chr(cp).upper()) > 1]
    for cp in upper_multi:
        add_fold(chr(cp))

    sigma_pool = [chr(c) for c in [
        0x41, 0x61, 0x391, 0x3b1, 0x3a3, 0x3c3, 0x3c2, 0x301, 0x345, 0x200d,
        0x27, 0x2e, 0x3a, 0x2b0, 0x2160, 0x24b6, 0xaa, 0x31, 0x2d, 0x2019,
        0x5f4, 0x130, 0xdf, 0x340, 0xfe0f,
    ]]
    while len(fold) < 260:
        s = ''.join(rng.choice(sigma_pool) for _ in range(rng.randint(1, 8)))
        add_fold(s)

    fold = fold[:260]

    lines = []
    lines.append(f"/// Generated by `scripts/gen_text_unicode_tests.py` from Unicode {VERSION}.")
    lines.append("/// Static expectations from Python's unicodedata and str methods; do not edit by hand.")
    lines.append("namespace app.text")
    lines.append("")

    def emit_arrays(name, values):
        lines.append(f"const {name}: [str; {len(values)}] = [")
        for s in values:
            lines.append("    " + blood_str(s) + ",")
        lines.append("]")
        lines.append("")

    emit_arrays("NORM_IN", norm)
    emit_arrays("NORM_NFD", [ud.normalize('NFD', s) for s in norm])
    emit_arrays("NORM_NFC", [ud.normalize('NFC', s) for s in norm])
    emit_arrays("FOLD_IN", fold)
    emit_arrays("FOLD_OUT", [s.lower() for s in fold])
    emit_arrays("UPPER_OUT", [s.upper() for s in fold])

    lines.append("test \"NFD and NFC match Python Unicode 15.1 data\" {")
    lines.append(f"    assert NORM_IN.len() == {len(norm)}u64")
    lines.append("    let i: u64 = 0u64")
    lines.append("    while i < NORM_IN.len() {")
    lines.append("        assert app.text.nfd(NORM_IN[i]) == NORM_NFD[i]")
    lines.append("        assert app.text.nfc(NORM_IN[i]) == NORM_NFC[i]")
    lines.append("        i += 1u64")
    lines.append("    }")
    lines.append("}")
    lines.append("")
    lines.append("test \"fold and upper match Python Unicode 15.1 data\" {")
    lines.append(f"    assert FOLD_IN.len() == {len(fold)}u64")
    lines.append("    let i: u64 = 0u64")
    lines.append("    while i < FOLD_IN.len() {")
    lines.append("        assert app.text.fold(FOLD_IN[i]) == FOLD_OUT[i]")
    lines.append("        assert app.text.upper(FOLD_IN[i]) == UPPER_OUT[i]")
    lines.append("        i += 1u64")
    lines.append("    }")
    lines.append("}")
    lines.append("")

    target = Path(__file__).resolve().parent.parent / "app" / "text_unicode_tests.blood"
    target.write_text("\n".join(lines))
    print(f"wrote {target}: {len(norm)} normalization, {len(fold)} case cases; Unicode {VERSION}")


if __name__ == "__main__":
    main()
