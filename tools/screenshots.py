#!/usr/bin/env python3
"""Скриншоты экранов локального приложения и проверка горизонтального переполнения.

Только для локальной разработки (см. README, «Проверка вёрстки»). Данные не меняет:
кроме входа, делает только GET.
"""

import argparse
import os
import re
import sys
from pathlib import Path
from urllib.parse import urlsplit

from playwright.sync_api import sync_playwright

TOOLS = Path(__file__).resolve().parent
OUT = TOOLS / "screenshots"

# Элементы, правый или левый край которых выходит за экран, — чтобы было что чинить.
CULPRITS_JS = """() => {
  const w = document.documentElement.clientWidth;
  return [...document.querySelectorAll('body *')]
    .filter(e => { const r = e.getBoundingClientRect(); return r.width && (r.right > w + 0.5 || r.left < -0.5); })
    .slice(0, 5)
    .map(e => e.tagName.toLowerCase() + (e.className ? '.' + String(e.className).trim().replace(/\\s+/g, '.') : '')
      + ' right=' + Math.round(e.getBoundingClientRect().right));
}"""


def app_password() -> str:
    if value := os.environ.get("APP_PASSWORD"):
        return value
    env = TOOLS.parent / ".env"
    if env.exists():
        for line in env.read_text().splitlines():
            if line.startswith("APP_PASSWORD="):
                return line.split("=", 1)[1].strip().strip("\"'")
    sys.exit("APP_PASSWORD не задан ни в окружении, ни в .env")


def log_in(context, base: str, password: str) -> None:
    """Cookie приложения — Secure, WebKit не принимает её по http://localhost,
    поэтому берём значение из Set-Cookie и кладём в контекст без Secure."""
    resp = context.request.post(f"{base}/login", form={"password": password}, max_redirects=0)
    match = re.search(r"session=([^;]+)", resp.headers.get("set-cookie", ""))
    if not match:
        sys.exit(f"Вход не удался: HTTP {resp.status}")
    context.add_cookies([{
        "name": "session",
        "value": match.group(1),
        "domain": urlsplit(base).hostname,
        "path": "/",
        "httpOnly": True,
        "secure": False,
        "sameSite": "Lax",
    }])


def open_note(page) -> None:
    summary = page.locator("details.more summary").first
    if summary.count():
        summary.click()
    else:
        print("  ! очередь пуста: раскрывать ✎ не у чего")


def first_problem(page, base: str) -> str | None:
    page.goto(f"{base}/problems")
    links = page.locator('a[href^="/problems/"]')
    return links.first.get_attribute("href").rsplit("/", 1)[1] if links.count() else None


def shoot(engine: str, context, base: str, problem: str | None) -> list[str]:
    page = context.new_page()
    problem = problem or first_problem(page, base)
    pages = [
        ("today", "/", None),
        ("today-note", "/", open_note),
        ("attempt-new", "/attempts/new", None),
        ("history", "/history", None),
        ("problems", "/problems", None),
        ("problem", f"/problems/{problem}" if problem else None, None),
        ("settings", "/settings", None),
    ]
    overflows = []
    for name, path, action in pages:
        if path is None:
            print(f"  ! {engine}-{name}: пропущено, задач нет")
            continue
        resp = page.goto(base + path, wait_until="networkidle")
        if not resp.ok or urlsplit(page.url).path == "/login":
            sys.exit(f"{path}: HTTP {resp.status}, адрес {page.url}")
        if action:
            action(page)
        scroll, client = page.evaluate(
            "() => [document.documentElement.scrollWidth, document.documentElement.clientWidth]"
        )
        if scroll > client:
            overflows.append(f"{engine}-{name} ({path}): {scroll} > {client}")
            overflows.extend(f"    {c}" for c in page.evaluate(CULPRITS_JS))
        page.screenshot(path=OUT / f"{engine}-{name}.png", full_page=True)
        print(f"  {engine}-{name}.png  {scroll}/{client}")
    page.close()
    return overflows


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base", default="http://localhost:8080")
    parser.add_argument("--problem", help="номер задачи для карточки (по умолчанию первая в списке)")
    args = parser.parse_args()
    password = app_password()
    OUT.mkdir(exist_ok=True)

    overflows = []
    with sync_playwright() as p:
        targets = [
            ("webkit", p.webkit, p.devices["iPhone 13"]),
            ("chromium", p.chromium, {
                "viewport": {"width": 360, "height": 780},
                "device_scale_factor": 2,
                "is_mobile": True,
                "has_touch": True,
            }),
        ]
        for engine, browser_type, options in targets:
            browser = browser_type.launch()
            context = browser.new_context(**options)
            log_in(context, args.base, password)
            overflows += shoot(engine, context, args.base, args.problem)
            browser.close()

    if overflows:
        print("\nГоризонтальное переполнение:")
        print("\n".join(overflows))
        sys.exit(1)
    print("\nГоризонтального переполнения нет.")


if __name__ == "__main__":
    main()
