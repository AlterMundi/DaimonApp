#!/usr/bin/env python3
"""Render a being's standing identity from the shared template.

The template is Markdown with `{{field}}` values and `{{#flag}}...{{/flag}}`
sections, kept only when the being's field is true (`{{^flag}}...{{/flag}}`
when false). Fields come from a JSON object. Every placeholder in a kept
section needs a field, and every field except `about` (free notes for people)
must be named by the template, so a renamed field cannot silently drop or
leave text.

  standing_identity_render.py TEMPLATE FIELDS            print the rendered text
  standing_identity_render.py TEMPLATE FIELDS --check F  exit 1 unless F equals it
"""
import argparse
import json
import re
import sys
from pathlib import Path

SECTION = re.compile(r"\{\{([#^])(\w+)\}\}\n?(.*?)\{\{/\2\}\}\n?", re.S)
VALUE = re.compile(r"\{\{(\w+)\}\}")
NOTES = "about"


class TemplateError(ValueError):
    pass


def render(template, fields):
    if not isinstance(fields, dict):
        raise TemplateError("fields must be a JSON object")
    named = {key for _, key, _ in SECTION.findall(template)} | set(VALUE.findall(template))

    def field(key, kind):
        if key not in fields:
            raise TemplateError(f"missing field: {key}")
        if not isinstance(fields[key], kind):
            raise TemplateError(f"field {key} must be {'true/false' if kind is bool else 'text'}")
        return fields[key]

    def section(match):
        sign, key, body = match.groups()
        return body if field(key, bool) == (sign == "#") else ""

    text = SECTION.sub(section, template)
    text = VALUE.sub(lambda match: field(match.group(1), str), text)
    if "{{" in text or "}}" in text:
        raise TemplateError("unbalanced template marker")
    unused = sorted(set(fields) - named - {NOTES})
    if unused:
        raise TemplateError(f"unused fields: {', '.join(unused)}")
    return text


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("template")
    parser.add_argument("fields")
    parser.add_argument("--check", help="rendered file that must equal the result")
    args = parser.parse_args(argv)
    text = render(Path(args.template).read_text(encoding="utf-8"),
                  json.loads(Path(args.fields).read_text(encoding="utf-8")))
    if args.check:
        same = Path(args.check).read_text(encoding="utf-8") == text
        print(json.dumps({"equal": same}))
        return 0 if same else 1
    sys.stdout.write(text)
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except TemplateError as error:
        raise SystemExit(f"standing identity template: {error}")
