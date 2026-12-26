"""Check the deployed search experience using only the three public websites."""

import re
import sys
from datetime import datetime

from playwright.sync_api import Error as PlaywrightError
from playwright.sync_api import Page, expect, sync_playwright

SITE = "https://super-duper277.github.io/lobsters-search/"
HN_THREAD = "https://news.ycombinator.com/item?id="
LOBSTERS_THREAD = "https://lobste.rs/s/"


def open_page(page: Page, url: str):
    print(f"Opening {url}")
    response = page.goto(url, wait_until="domcontentloaded", timeout=30_000)
    if not response or not response.ok:
        status = response.status if response else "no response"
        raise RuntimeError(f"{url}: {status}")


def front_page(page: Page, url: str, selector: str, attribute: str, pattern: str):
    open_page(page, url)
    rows = page.locator(selector)
    rows.first.wait_for()
    ids = rows.evaluate_all("(rows, attr) => rows.map(row => row.getAttribute(attr))", attribute)
    if not ids or not all(value and re.fullmatch(pattern, value) for value in ids):
        raise RuntimeError(f"{url}: could not read story IDs")
    print(f"Found {len(ids)} stories; first ID: {ids[0]}")
    return ids


def check_search(page: Page, story_id: str, thread: str, home_selector: str):
    open_page(page, f"{SITE}#q={story_id}")
    box = page.get_by_role("searchbox")
    expect(box).to_have_value(story_id)
    # The same link may already be on the homepage. Wait for actual search results.
    expect(page.locator("#order")).to_be_visible()
    link = page.locator(f'#results h3 a[href="{thread}{story_id}"]')
    expect(link, f"Missing result for {thread}{story_id}").to_be_visible()
    print(f"Found {thread}{story_id}")

    source = page.get_by_role("combobox", name="Filter by source")
    expect(source).to_have_value("both")
    site, other = ("Hacker News", "Lobsters") if thread == HN_THREAD else ("Lobsters", "Hacker News")
    source.select_option(label=other)
    expect(link).to_have_count(0)
    source.select_option(label=site)
    expect(link).to_be_visible()

    page.locator(home_selector).click()
    expect(box).to_have_value("")
    expect(source).to_have_value("both")
    expect(page).to_have_url(SITE)
    expect(page.locator("#order")).to_be_hidden()


def check(page: Page):
    page.set_default_timeout(15_000)
    expect.set_options(timeout=15_000)
    hn = front_page(
        page, "https://news.ycombinator.com/best", "tr.athing.submission:visible", "id", r"[0-9]+"
    )
    check_search(page, hn[0], HN_THREAD, "#home svg")
    lobsters = front_page(
        page, "https://lobste.rs/", "li.story:visible", "data-shortid", r"[a-zA-Z0-9]+"
    )
    check_search(page, lobsters[0], LOBSTERS_THREAD, "#home")

    rows = page.locator("#results > li:visible")
    expect(rows).to_have_count(10)
    links = rows.locator("h3 a:visible").evaluate_all("links => links.map(a => a.href)")
    times = rows.locator("time:visible").evaluate_all("times => times.map(t => t.dateTime)")
    dates = [datetime.fromisoformat(value.replace("Z", "+00:00")) for value in times]
    if len(dates) != 10 or dates != sorted(dates, reverse=True):
        raise RuntimeError(f"Homepage is not newest first: {times}")

    for name, prefix, ids in [
        ("Hacker News", HN_THREAD, hn),
        ("Lobsters", LOBSTERS_THREAD, lobsters),
    ]:
        featured = {link for link in links if link.startswith(prefix)}
        overlap = featured.intersection(prefix + story_id for story_id in ids)
        print(f"{name}: {len(featured)} featured, {len(overlap)} still on the front page")
        if len(featured) != 5 or not overlap:
            raise RuntimeError(
                f"{name}: expected five distinct stories and at least one live match; "
                f"got {sorted(featured)}"
            )


if __name__ == "__main__":
    try:
        with sync_playwright() as playwright:
            browser = playwright.chromium.launch(channel="chrome", headless=True)
            try:
                check(browser.new_page())
            finally:
                browser.close()
    except (AssertionError, PlaywrightError, RuntimeError, ValueError) as error:
        sys.exit(f"Site check failed: {error}")
    print("Site check passed.")
