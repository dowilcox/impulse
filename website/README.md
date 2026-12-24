# impulse-terminal.app

The source of the Impulse website: the homepage with its real-app micro-reels,
the documentation (built from `docs/*.md`), and the changelog (from
`CHANGELOG.md`). Nothing in the built site is committed; `scripts/build-site.py`
generates it into `website/_site/`.

```sh
pip install -r website/requirements.txt
python3 scripts/build-site.py --serve    # http://127.0.0.1:8000, rebuilds and reloads on every change
python3 scripts/build-site.py --check    # one build; fails on a broken link, anchor, image or reel
```

## What's here

| Path | What it is |
| --- | --- |
| `index.html` | The homepage. `{{placeholders}}` (version, repo URL, partials) are filled in by the build. |
| `404.html` | The page GitHub Pages serves for a missing URL. |
| `templates/doc.html` | The layout of every docs page and the changelog. |
| `templates/_*.html` | Partials: `_topbar.html` is `{{topbar}}`, `_search.html` is `{{search}}`. |
| `assets/site.css`, `site.js` | Shared by every page: colors (Tokyo Night), the top bar, search, docs. |
| `assets/home.css`, `home.js` | The homepage: micro-reel chapter player, interactive signal grid, orbiting beam frame, spotlight bento cards, theme scrubber, 19-theme explorer, and OS-aware install tabs. |
| `assets/reels/*.{mp4,webm,png}` | Silent looping real-app captures (and poster frames) generated from the actual GPUI app by `scripts/docs/reels.py`. |

The build adds the rest: the fonts and highlight.js from `vendor/`, the logo,
the docs screenshots, `assets/themes.js` (lightweight palette swatches read
directly from `impulse-kit/resources/themes/*.toml`), `assets/search-index.js`,
`sitemap.xml`, and `CNAME`.

## Regenerating the homepage micro-reels

The five hero reels (`terminal`, `agents`, `tasks`, `review`, `editor`) are
captured headlessly from the real macOS GPUI app running against the `trailhead`
demo project (`scripts/docs/make_demo.py`), so they stay in sync whenever the
app's UI changes:

```sh
./scripts/build.sh --dev              # builds target/debug/impulse-app with --features impulse-app/snapshot
python3 scripts/docs/reels.py         # re-captures all five reels (needs ffmpeg on PATH)
python3 scripts/docs/reels.py review  # re-capture a single reel
```

## The docs

Pages come from `docs/*.md` and the sidebar follows `docs/README.md`: each
`## Section` with a list of links to pages is a group, in that order. To add a
page, write `docs/<name>.md` and link it from a section of `docs/README.md`; it
is published at `/docs/<name>/`. Links between pages, anchors and screenshots
are written the way GitHub renders them (`git.md#merge-conflicts`,
`images/x.png`) and work in both places. Links to other files in the
repository become links to them on GitHub.

## Publishing

`.github/workflows/website.yml` builds the site with `--check` on every push to
`main` that changes `docs/`, `website/`, `CHANGELOG.md`, `VERSION`, the themes
or the build script, and deploys it to GitHub Pages. Pull requests that touch
the docs get the same check without the deploy. It can also be run by hand
from the Actions tab.

One-time setup. The site is served from `www.impulse-terminal.app`; the bare
domain only redirects there.

1. In the repository's **Settings ▸ Pages**, set **Source** to **GitHub Actions** and
   **Custom domain** to `www.impulse-terminal.app`. Once the certificate is issued,
   turn on **Enforce HTTPS**. (With Actions deployments this setting, not the
   `CNAME` file the build writes, is what GitHub uses.)
2. In Cloudflare DNS, `www` is a `CNAME` to `dowilcox.github.io`. Leave it
   **DNS only** until GitHub has issued the certificate; if you proxy it later,
   set SSL/TLS to **Full** (Flexible plus Enforce HTTPS loops).
3. Redirect the bare domain with a Cloudflare **Redirect Rule** on
   `impulse-terminal.app`: a 301 to the dynamic URL
   `concat("https://www.impulse-terminal.app", http.request.uri.path)` with
   **Preserve query string** on, so old links like `/docs/git/` land on the same
   page. The bare domain needs a proxied (orange cloud) DNS record for the rule
   to run, such as `A @ 192.0.2.1`.
