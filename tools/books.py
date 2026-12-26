#!/usr/bin/env python3
"""Makes the catalogue of free books that ships inside `luce`: crates/core/data/books.json.z

Every book is one public repository of Standard Ebooks (https://standardebooks.org) on GitHub. This
asks GitHub what each says about itself, and keeps which commit that was, so what is offered is
what is fetched. Needs a GitHub token in GITHUB_TOKEN, or `gh` signed in. About a minute.

    python3 tools/books.py [where/to/put/it]
"""

import concurrent.futures as futures
import html
import json
import os
import re
import subprocess
import sys
import time
import urllib.error
import urllib.request
import xml.etree.ElementTree as xml
import zlib

OWNER = "standardebooks"
OUT = os.path.join(os.path.dirname(__file__), "../crates/core/data/books.json.z")
DC = "{http://purl.org/dc/elements/1.1/}"
OPF = "{http://www.idpf.org/2007/opf}"


def token():
    found = os.environ.get("GITHUB_TOKEN") or os.environ.get("GH_TOKEN")
    return found or subprocess.run(["gh", "auth", "token"], capture_output=True, text=True, check=True).stdout.strip()


TOKEN = token()


def ask(query, **values):
    body = json.dumps({"query": query, "variables": values}).encode()
    for wait in (2, 5, 15, 45, None):
        request = urllib.request.Request("https://api.github.com/graphql", body, {"Authorization": f"bearer {TOKEN}", "User-Agent": "luce-books"})
        try:
            with urllib.request.urlopen(request, timeout=60) as answer:
                got = json.load(answer)
            if got.get("data"):
                return got["data"]
            problem = got.get("errors")
        except (urllib.error.URLError, TimeoutError, ConnectionError) as error:
            problem = error
        if wait is None:
            raise SystemExit(f"GitHub didn't answer: {problem}")
        time.sleep(wait)


def names():
    """Books are named writer_title; the tools and the website aren't."""
    query = """query($owner: String!, $after: String) { organization(login: $owner) {
        repositories(first: 100, after: $after, privacy: PUBLIC) { pageInfo { hasNextPage endCursor } nodes { name isArchived isFork } } } }"""
    after, out = None, []
    while True:
        page = ask(query, owner=OWNER, after=after)["organization"]["repositories"]
        out += [node["name"] for node in page["nodes"] if "_" in node["name"] and not node["isFork"]]
        if not page["pageInfo"]["hasNextPage"]:
            return sorted(set(out))
        after = page["pageInfo"]["endCursor"]


def many(some):
    parts = [
        f'r{n}: repository(owner: "{OWNER}", name: {json.dumps(name)}) {{ name diskUsage head: object(expression: "HEAD") {{ oid }} '
        'opf: object(expression: "HEAD:src/epub/content.opf") { ... on Blob { text } } }'
        for n, name in enumerate(some)
    ]
    return list(ask("{" + " ".join(parts) + "}").values())


def words(text):
    text = re.sub(r"</(p|li|blockquote|h\d)>|<br/?>", " ", html.unescape(text or ""))
    return re.sub(r"\s+", " ", html.unescape(re.sub(r"<[^>]+>", "", text))).strip()


def book(repo):
    if not repo or not repo["opf"] or not repo["opf"].get("text"):
        return None
    meta = xml.fromstring(repo["opf"]["text"].encode()).find(f"{OPF}metadata")
    says = lambda name: [words(each.text) for each in meta.findall(f"{OPF}meta") if each.get("property") == name]
    first = lambda all: next(iter(all), "")
    by = [(each.get("id") or "", words(each.text)) for each in meta.findall(f"{DC}creator")]
    helped = [(each.get("id") or "", words(each.text)) for each in meta.findall(f"{DC}contributor")]
    date = first([each.text or "" for each in meta.findall(f"{DC}date")])
    title = first([words(each.text) for each in meta.findall(f"{DC}title") if each.get("id") == "title"]) or first([words(each.text) for each in meta.findall(f"{DC}title")])
    # Not out yet: their editors are still at work on it.
    if not title or not by or not date or date.startswith("1900"):
        return None
    about = words(first([each.text for each in meta.findall(f"{DC}description")]))
    out = {
        "id": repo["name"],
        "at": repo["head"]["oid"],
        "title": title,
        "by": [name for _, name in by],
        "with": [name for id, name in helped if id.startswith("translator")],
        "short": first(says("schema:abstract")),
        "about": about if len(about) < 700 else about[:700].rsplit(" ", 1)[0] + "…",
        "kinds": says("schema:genre"),
        "words": int(first(says("schema:wordCount")) or 0),
        "ease": float(first(says("schema:educationalLevel")) or 0),
        "since": date[:10],
        # With pictures at the size they were scanned. Luce fetches these file by file, without them.
        "big": repo["diskUsage"] > 30_000,
    }
    return {name: value for name, value in out.items() if value}


def main():
    out = sys.argv[1] if len(sys.argv) > 1 else OUT
    every = names()
    lots = [every[at : at + 40] for at in range(0, len(every), 40)]
    with futures.ThreadPoolExecutor(8) as pool:
        found = [book(repo) for lot in pool.map(many, lots) for repo in lot]
    books = sorted(filter(None, found), key=lambda book: book["id"])
    # A bad day at the other end mustn't empty everyone's shelf.
    if len(books) < 1000 or len(books) < len(every) * 0.9:
        raise SystemExit(f"Only {len(books)} of {len(every)} could be read. Nothing was written.")
    try:
        with open(out, "rb") as file:
            if json.loads(zlib.decompress(file.read()))["books"] == books:
                return print(f"{len(books)} books, and nothing new")
    except (OSError, ValueError, KeyError, zlib.error):
        pass
    made = time.strftime("%Y-%m-%d", time.gmtime())
    text = json.dumps({"from": "https://standardebooks.org", "made": made, "books": books}, ensure_ascii=False, separators=(",", ":"))
    os.makedirs(os.path.dirname(os.path.abspath(out)), exist_ok=True)
    with open(out, "wb") as file:
        file.write(zlib.compress(text.encode(), 9))
    print(f"{len(books)} books of {len(every)}, {os.path.getsize(out) / 1e6:.2f} MB, {len(text.encode()) / 1e6:.2f} MB read")


if __name__ == "__main__":
    main()
