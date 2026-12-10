#!/usr/bin/env python3
"""Рисует static/apple-touch-icon.png (180×180) из static/favicon.svg. Запускать вручную
после смены значка: `tools/.venv/bin/python tools/make_icons.py`, результат закоммитить."""

from pathlib import Path

from playwright.sync_api import sync_playwright

STATIC = Path(__file__).resolve().parent.parent / "static"


def main() -> None:
    # iOS сам скругляет углы и не терпит прозрачности: вместо круга — квадрат во весь холст.
    svg = (STATIC / "favicon.svg").read_text()
    svg = svg.replace('<circle cx="16" cy="16" r="16"', '<rect width="32" height="32"')
    svg = svg.replace("<svg ", '<svg width="180" height="180" ', 1)
    with sync_playwright() as p:
        browser = p.chromium.launch()
        page = browser.new_page(viewport={"width": 180, "height": 180})
        page.set_content(f'<style>body{{margin:0}}svg{{display:block}}</style>{svg}')
        page.screenshot(path=STATIC / "apple-touch-icon.png")
        browser.close()


if __name__ == "__main__":
    main()
