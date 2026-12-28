#!/usr/bin/env python3
"""Keeps the app's look behind one line (docs/design-system.md, Looks).

The look is the folder ui/looks/flectar with the values, the font, a face for
each control and the icons by role. The build takes it as the `look` library,
and the rest of the UI reaches it through the files that hand it on. This fails
when

- a view or a control names an icon's file instead of its role, `Icons.archive`,
- the look's list of icons doesn't match the files in ui/icons/lucide,
- a file imports from the look's folder, or from the `look` library, instead of
  from the files that hand it on,
- a file of the UI takes Slint's own scroll view or list instead of
  ui/scroll-view.slint's,
- a text of the UI takes the red of a fill, too dark to read on a dark ground,
  instead of the look's red for text,
- a face handles the pointer, the keyboard or the accessibility tree, which
  are its control's to handle,
- a `slint!` test that draws the app's UI names no look,
- slint-project.json names another folder than the look's.

--fix writes the look's list of icons, and turns each icon named by file into
its role.
"""
import json
import os
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
UI = ROOT / "ui"
LOOKS = UI / "looks"
LOOK = LOOKS / "flectar"
ENTRY = UI / "look.slint"
# The files that hand a look on, the only ones to import from the library.
HANDS_ON = {ENTRY, UI / "look-parts.slint", UI / "look-host.slint", UI / "design-system.slint",
            UI / "scroll-view.slint", UI / "typography.slint", UI / "typeface.slint"}
# The destinations as the navigation at the bottom of a phone shows them, each
# by the icon it is the filled drawing of.
NAV_GLYPHS = {"nav-mail": "mail", "nav-calendar": "calendar", "nav-contacts": "contacts"}
LUCIDE = UI / "icons" / "lucide"
FAMILIES = {"outline": "", "filled": "-filled"}
MACRO = re.compile(r"\bslint!\s*\{")
LOOK_ATTRIBUTE = '#[library_path(look) = "ui/looks/flectar"]'

ICON_FILE = re.compile(r'@image-url\("[^"]*icons/[a-z0-9-]+/(outline|filled)/([^/"]+)\.svg"\)')
IMPORT = re.compile(r'^import\s*\{([^}]*)\}\s*from\s*"([^"]+)"\s*;[ \t]*\n', re.M)
LOOK_IMPORT = re.compile(r'from\s*"(?:@look\b|[^"]*\blooks/)[^"]*"')
SLINT_SCROLLS = re.compile(r'^import\s*\{[^}]*\b(?:ScrollView|ListView)\b[^}]*\}\s*from\s*"std-widgets\.slint"')
FILL_RED = re.compile(r"(?<![\w-])(?:text-)?color\s*:[^;{}]*\bAppTheme\.destructive(?![\w-])")
BEHAVIOR = re.compile(r"\b(TouchArea|FocusScope|FocusVisibleScope|SwipeGestureHandler|TextInput)\b"
                      r"|\baccessible-(?!role:\s*none\b)[a-z-]+\s*(?::|=>)")

def sources():
    files = sorted(UI.rglob("*.slint")) + sorted((ROOT / "docs" / "design-system").glob("*.slint"))
    return [path for path in files if not any(part.startswith(".") for part in path.relative_to(ROOT).parts)]


def name(path):
    return path.relative_to(ROOT).as_posix()


def roles():
    """The icons the app names: the two families of the set, and the
    destinations of a phone's navigation (NAV_GLYPHS)."""
    found = []
    for family, suffix in FAMILIES.items():
        for icon in sorted((LUCIDE / family).glob("*.svg")):
            if not re.fullmatch(r"[a-z][a-z0-9-]*", icon.stem):
                raise SystemExit(f"{name(icon)}: an icon's name is lowercase letters, digits and dashes")
            found.append((icon.stem + suffix, family, icon.name))
    for role, stem in NAV_GLYPHS.items():
        if not (LUCIDE / "filled" / f"{stem}.svg").exists():
            raise SystemExit(f"{role}: {name(LUCIDE / 'filled' / (stem + '.svg'))} isn't there")
        found.append((role, "filled", f"{stem}.svg"))
    names = [role for role, _, _ in found]
    twice = sorted({role for role in names if names.count(role) > 1})
    if twice:
        raise SystemExit("Two icons would share the role " + ", ".join(twice))
    return sorted(found)


def look_icons():
    """The look's icons.slint, from its icon set."""
    head = ("// The look's icons by role: Lucide's outlines, and the filled family made\n"
            "// from them as `-filled` (docs/design-system.md, Looks). The list comes from\n"
            "// ui/icons/lucide; scripts/check-looks.py --fix writes it. A `nav-` role is\n"
            "// a destination as the navigation at the bottom of a phone shows it, the\n"
            "// filled drawing.\n")
    lines = [f"    out property <image> {role}: "
             f'@image-url("../../icons/lucide/{family}/{file}");\n' for role, family, file in roles()]
    return head + "export global Icons {\n" + "".join(lines) + "}\n"


def icons_import(path):
    """Where `path` imports Icons from: the look itself, or the file that hands it on."""
    if LOOKS in path.parents:
        return "icons.slint"
    return pathlib.PurePosixPath(os.path.relpath(ENTRY, path.parent)).as_posix()


def with_roles(path, text):
    """`text` with each icon named by file turned into its role, and the import it needs."""
    replaced = ICON_FILE.sub(lambda found: "Icons." + found.group(2) + FAMILIES[found.group(1)], text)
    if replaced == text:
        return text
    source = icons_import(path)
    for found in IMPORT.finditer(replaced):
        if found.group(2) == source:
            names = {part.strip() for part in found.group(1).split(",") if part.strip()} | {"Icons"}
            line = "import { " + ", ".join(sorted(names)) + ' } from "' + source + '";\n'
            return replaced[:found.start()] + line + replaced[found.end():]
    line = 'import { Icons } from "' + source + '";\n'
    imports = list(re.finditer(r"^import\b[^;]*;[ \t]*\n", replaced, re.M))
    at = imports[-1].end() if imports else 0
    return replaced[:at] + line + replaced[at:]


def check_faces():
    problems = []
    for path in sorted(LOOK.glob("*.slint")):
        if path.name == "icons.slint":
            continue
        for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            if BEHAVIOR.search(line):
                problems.append(f"{name(path)}:{number}: a face only draws. The pointer, the keyboard "
                                "and the accessibility tree belong to its control.")
    return problems


def check_macros():
    """A `slint!` macro reads no project file, so one that draws the app's UI names the look."""
    problems = []
    for path in sorted((ROOT / "tests").glob("*.rs")) + sorted((ROOT / "src").rglob("*.rs")):
        text = path.read_text(encoding="utf-8")
        for found in MACRO.finditer(text):
            depth, end = 1, found.end()
            while depth and end < len(text):
                depth += {"{": 1, "}": -1}.get(text[end], 0)
                end += 1
            body = text[found.end():end]
            if re.search(r'from\s*"\.\./(?:ui|docs)/', body) and LOOK_ATTRIBUTE not in body:
                line = text.count("\n", 0, found.start()) + 1
                problems.append(f"{name(path)}:{line}: this `slint!` draws the app's UI without naming the "
                                f"look. Add `{LOOK_ATTRIBUTE}` under its edition.")
    return problems


def check_project():
    """slint-project.json tells the build, the tools and editors where the look is."""
    wanted = LOOK.relative_to(ROOT).as_posix()
    try:
        project = json.loads((ROOT / "slint-project.json").read_text(encoding="utf-8"))
        named = project.get("library-paths", {}).get("look")
    except (OSError, ValueError) as error:
        return [f"slint-project.json can't be read: {error}"]
    if named != wanted:
        return [f'slint-project.json names {named!r} as the `look` library. The look is "{wanted}".']
    return []


def main():
    fix = sys.argv[1:] == ["--fix"]
    if sys.argv[1:] and not fix:
        print(__doc__, file=sys.stderr)
        return 2
    problems = []
    icons = LOOK / "icons.slint"
    expected = look_icons()
    if not icons.exists() or icons.read_text(encoding="utf-8") != expected:
        if fix:
            icons.write_text(expected, encoding="utf-8")
            print(f"wrote {name(icons)}")
        else:
            problems.append(f"{name(icons)} doesn't list the icons in {name(LUCIDE)}. "
                            "Run scripts/check-looks.py --fix.")
    changed = 0
    for path in sources():
        if path.name == "icons.slint" and LOOKS in path.parents:
            continue
        text = path.read_text(encoding="utf-8")
        if fix:
            replaced = with_roles(path, text)
            if replaced != text:
                path.write_text(replaced, encoding="utf-8")
                changed += 1
                text = replaced
        for number, line in enumerate(text.splitlines(), 1):
            for found in ICON_FILE.finditer(line):
                problems.append(f"{name(path)}:{number}: names an icon's file. Use "
                                f"Icons.{found.group(2)}{FAMILIES[found.group(1)]} instead, or run "
                                "scripts/check-looks.py --fix (docs/design-system.md, Looks).")
            if LOOKS not in path.parents and path not in HANDS_ON and LOOK_IMPORT.search(line):
                problems.append(f"{name(path)}:{number}: imports from a look. Import its faces and icons "
                                "from ui/look.slint, its parts from ui/look-parts.slint, its values "
                                "from ui/design-system.slint and ui/typography.slint, and its font "
                                "from ui/typeface.slint.")
            if not path.is_relative_to(UI) or LOOKS in path.parents:
                continue
            if SLINT_SCROLLS.search(line):
                problems.append(f"{name(path)}:{number}: imports Slint's own scroll view. "
                                "Import ScrollView and ListView from ui/scroll-view.slint.")
            if FILL_RED.search(line):
                problems.append(f"{name(path)}:{number}: gives a text the red of a fill. "
                                "Take AppTheme.destructive-text.")
    if fix:
        print(f"{changed} files now name their icons by role")
    problems += check_faces()
    problems += check_macros()
    problems += check_project()
    for problem in problems:
        print(problem, file=sys.stderr)
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
