# purchases

`purchases` is a command-line tool that collects your online orders into a local SQLite database, so you can search them, categorize them and add up what you spent.

- Reads order history from Amazon, Rakuten Ichiba, Yahoo! Shopping Japan, Mercari Japan, AliExpress and Shopify shops.
- Finds purchases in Gmail receipts and matches them to store orders, so each purchase counts once.
- Searches Japanese and English text, including model numbers written with or without hyphens.
- Keeps original currencies and converts reports with exchange rates from the purchase date.
- Optionally uses a language model to add English names, makers, models and categories.

## Status

This is an early version. Store pages change without notice, and `purchases` stops with an error when it does not recognize a page.

| Store | Tested with |
|---|---|
| Amazon.co.jp | A real account and sample pages |
| Amazon.com, Amazon.de, Amazon.co.za | Sample pages |
| Other Amazon sites | Not tested individually |
| Rakuten, Yahoo! Shopping, Mercari, AliExpress, Shopify | Sample pages |

Development and testing happen on macOS. The code also supports Linux, but that is untested.

## Install

You need:

- Node.js 20 or later, with npm
- Google Chrome

Some features need more:

- Gmail scanning uses the `gog` command, signed in to your Google account.
- `update photos` needs `curl` and ImageMagick 7 (`magick`) with AVIF support.
- `skills install` needs Node.js 22.20 or later, and Git.
- Model features use [OMP](https://github.com/can1357/oh-my-pi) by default, or Pi or OpenCode.

Install the latest release with [mise](https://mise.jdx.dev):

```bash
mise use -g github:boazy/purchase-tracker
```

You can also download an archive for macOS or Linux from the [releases page](https://github.com/boazy/purchase-tracker/releases), or build from source with Rust 1.89 or later:

```bash
cargo install --locked --git https://github.com/boazy/purchase-tracker
```

The first sign-in or sync downloads Playwright, the library that controls Chrome. It uses your installed Chrome and does not download another browser.

## Get started

Register a store. A Chrome window opens. Sign in, and the window closes once your order history appears.

```bash
purchases account login amazon.co.jp
```

Then read your orders and search them:

```bash
purchases sync amazon.co.jp
purchases search 電池
```

The first sync reads your full order history and can take a long time. Later syncs start 30 days before the previous one, to pick up delivery changes and refunds. They check those recent orders again even if nothing changed.

`purchases sync --all` refreshes everything you registered. Each source has its own line, showing how far it is and roughly how long is left:

```text
✓ amazon.co.jp  212 orders checked · 9 items new or changed · 6m 40s
⠹ rakuten       ━━━━━━━╸────────────────  33% 41 of 124 orders · 2m 05s left · back to Mar 2025
  yahoo         waiting
```

A `~` before the percentage means the store does not say how many orders there are, so it is estimated from order dates.

Amazon asks for the password again when Chrome runs without a window, so Amazon syncs open a minimized Chrome window. Leave it open until the sync ends.

You can stop a sync at any time with Ctrl-C. Orders already read are saved, and the next sync continues from there. They appear in searches once the sync of that store completes. If the store's login expires partway, sign in with `purchases account login` again and sync to continue. If you sign in as a different customer, orders saved for the previous one are dropped. Give each customer its own `--account` label; otherwise, run the next sync with `--full`, because it would only go back to 30 days before the previous customer's last sync.

### Store names

| Store | Name |
|---|---|
| Amazon | The site's domain, such as `amazon.co.jp` or `amazon.com` |
| Rakuten Ichiba | `rakuten` |
| Yahoo! Shopping Japan | `yahoo` |
| Mercari Japan | `mercari` |
| AliExpress | `aliexpress` |
| Shopify shop | Its account page, such as `https://shop.example/account` |

To use several accounts with one store, give each a label with `--account`, such as `--account work`.

### Reuse an existing browser login

You can copy one store's cookies from Chrome, Brave, Vivaldi, Edge, Firefox or Safari instead of signing in again:

```bash
purchases account login rakuten --from firefox
purchases account login amazon.co.jp --from firefox --container Shopping
purchases account login yahoo --from chrome --profile "Profile 1"
```

On macOS, Chrome, Brave, Vivaldi and Edge ask for Keychain access. Safari requires Full Disk Access for your terminal. If the store does not accept the copied login, open your order history in that browser and try again, or sign in without `--from`.

## Search

```bash
purchases search WH-1000XM5
purchases search                  # everything
purchases search | jq -r '[.purchased, .total, .currency, .title] | @tsv'
```

Results are JSON, one purchased line per row, newest first. They include links to the order page and the Gmail receipt when available. The term must appear as one contiguous piece of text, so search `sony` and `headphones` separately. Case and hyphens are ignored.

## Browse purchases in a browser

Run `purchases web` and open the address it prints. The app listens on `127.0.0.1:8787`. Use `purchases web --port 0` to pick a free port. Anyone on the same computer who can connect to that port can read and merge purchases. Press Ctrl-C to stop the server.

Search by name, model or order number, filter by source or category, and open a purchase to see its details and links. To merge duplicate records, select two purchases in the same currency and choose which one to keep. **Merging is permanent.** The chosen title, price and quantity count once. The ledger keeps both source references, so later syncs recognize both records.

The **Statistics** tab shows the same numbers as [`purchases db stats`](#database-statistics). Select a shop there to list its purchases.

### Product photos

```bash
purchases sync rakuten --full
purchases update photos
```

Sync saves image links when the store provides them. For older orders, use `--full` with each store you want to revisit. For Amazon orders with a product ID, `update photos` can also try the catalog image without a new sync.

`update photos` fetches up to 500 missing or changed images per run, four at a time. It stores AVIF thumbnails no larger than 256 × 256 pixels in the ledger. Use `--limit 50` for a smaller batch or `--jobs 2` for fewer simultaneous downloads. If the store returns a placeholder or no image, the command skips that link on later runs. Use `--force` to retry those links and refresh saved images. Browsing uses only local thumbnails.

## Reports

```bash
purchases report                  # merchandise total in your reporting currency
purchases report --paid           # recorded payments instead
purchases report --rate USD=150   # use your own rate for a currency
purchases report --offline        # use only rates already downloaded
```

Reports cover the whole ledger and leave out cancelled, refunded, returned, unpaid and expired purchases. `--paid` fails if any purchase has no recorded payment.

## Database statistics

```bash
purchases db stats
```

This prints the size of the database and what takes up the space. It then counts purchases by shop, year and top-level category, including cancelled and refunded ones. For each shop it also shows how many purchases have a photo, the first and latest purchase dates, and the last sync. A merged purchase counts once, under the shop of the record you kept.

## Gmail receipts

```bash
purchases mail probe you@example.com  # check access
purchases mail scan you@example.com   # find purchases and add them
```

A scan reads the last 30 days of mail whose subject contains a purchase word such as "order", "receipt" or "注文", and skips Gmail's Promotions category. It also skips order emails from the stores you registered, because `sync` reads those orders; set `skip_synced_stores = false` under `[mail]` in the [configuration](#configuration) to read them too. Shops registered with a `shopify.com` address are not skipped, because that address does not show which domain their emails come from. Each scan reads new mail first and then continues with older mail where the previous scan stopped. To go further back or look for something else, preview the matches first. `mail search` sends nothing to a model:

```bash
purchases mail search you@example.com --since 2020-01-01
purchases mail search you@example.com --since all --keyword 注文 --keyword "your order"
purchases mail search you@example.com --since 2019-01-01 --until 2019-12-31 --filter "from:rakuten.co.jp"
```

Then run `mail scan` with the same options. It checks 100 new messages at a time unless you set `--limit`. Messages already scanned are skipped, so repeat the command to continue.

With OMP, a scan first asks OMP's `judge` model which messages may contain a purchase, and your default model reads only those, 10 per request. If an answer looks wrong, that message is read again on its own. `mail search` lists the others as `skipped`. Set `judge_model = ""` under `[mail]` to have every message read. If OMP has no judge model, or you use Pi or OpenCode, every message is read.

| Option | Meaning |
|---|---|
| `--since`, `--until` | First and last date. `--since all` covers all mail |
| `--keyword` | Word or phrase in the subject, instead of the configured list. Repeat it to match any of several |
| `--filter` | Conditions as in Gmail's search box, instead of the configured filter and exclusions. Order emails from registered stores are included |
| `--any-subject` | Ignore subjects. Needs `--filter` |

To change what every scan looks for, including `sync --all`, change the settings under `[mail]` in the [configuration](#configuration).

The model can misread an email. To check purchases before they are added, write them to a file, remove any that are wrong and import the rest:

```bash
purchases mail scan you@example.com -o found.json
purchases import found.json
```

Purchases written to a file are not added by later scans, only by `import`. To write out everything still waiting without reading new mail, add `--limit 0`.

Several emails about one order count once if they state the same order number, item, price and quantity. Without an order number, or with a short one such as `#1001` that other shops may also use, they are kept as separate purchases. A receipt that states no purchase date gets the date the email arrived. If a message cannot be read, the scan reports why, continues with the rest and tries that message again in a later scan, after any new messages. `purchases mail add you@example.com` includes the account in `sync --all`.

## Remove purchases

```bash
purchases remove 123 456      # by the ID that search shows
purchases dedup --dry-run     # show purchases recorded twice
purchases dedup               # remove them
```

`remove` cannot be undone. Later syncs and scans do not add the purchase again, although another email about the same order still can.

`dedup` compares purchases with a similar title or the same price that are dated up to 7 days apart, and asks your model whether they are the same item from the same order at the same shop. It prints each one it removes and why. The purchase that is kept takes over the order lines and receipts of the other, so later syncs and scans do not add it back. Pairs found to be different are remembered and not compared again.

Two lines that one store account or one email lists separately are never treated as duplicates, nor are purchases with different order numbers. Duplicates therefore come from emails, or from one store registered under two account labels.

## Names and categories

```bash
purchases enrich
purchases ask --search 電池 'Which batteries do I buy most often?'
```

`enrich` adds an English name, maker, model and category to items that lack an English name. It handles up to 500 items per run unless you set `--limit`. If one fails, it reports why, continues, and tries that item again in a later run after the others. `ask` answers a question about up to 20 matching purchases.

With OMP, `enrich` uses two models: your default model names the products, 20 per request, and OMP's `judge` model picks each category. If OMP has no judge model, the naming model picks the category too. Pi and OpenCode use one model for both.

With OMP, `enrich` works on 8 batches of 20 items at a time and saves each batch when it is ready. `--jobs 16` is faster. Use a lower number if your provider reports a rate limit. If OMP or your provider refuses a request, for example because of a rate limit or an expired login, `enrich` stops and says why. Run it again to continue. Pi and OpenCode work on one batch at a time.

The default hierarchy has 755 specific categories, grouped under broader ones. `purchases categories` prints it. `purchases reclassify` changes it and moves existing items by rules, showing a preview unless you add `--apply`.

## Daily sync

```bash
purchases schedule install --at 07:30
purchases schedule status
purchases schedule remove
```

This runs `purchases sync --all` with launchd on macOS or a systemd user timer on Linux. Amazon needs a desktop session, because it syncs in a Chrome window.

## Configuration

```bash
purchases config generate   # create an example config file and print its location
purchases config show       # print the config file and its location, and check it
```

Settings are read from `~/.config/purchases/config.toml` each time a command runs. The file and every setting in it are optional. The generated file explains each setting and leaves them all commented out, so nothing changes until you edit it. `config generate` never overwrites an existing file. These are the defaults:

```toml
reporting_currency = "JPY"
harness = "omp"          # or "pi", "opencode"
store_history = "all"    # or a number of days

[enrich]                 # OMP only
name_model = "@default"  # names products
category_model = "@judge"  # picks categories

[redact]                 # removed before text is sent to a model
builtin = ["email", "phone", "url", "address", "card"]
patterns = []            # extra regular expressions to remove
terms = []               # exact text to remove, such as your name

[mail]                   # Gmail scans
history = 30             # days, or "all"
filter = "-category:promotions"  # as in Gmail's search box
exclude_domains = []     # sender domains to skip, in addition to filter
exclude_keywords = []    # subject words to skip, in addition to filter
skip_synced_stores = true  # skip order emails from registered stores
judge_model = "@judge"   # picks the emails worth reading, "" for all; OMP only
```

Keep each setting under its heading, and the first three above all headings.

Add `model = "provider/name"` above the headings to override the harness's default model. `name_model` follows it unless you set `name_model` too.
`keywords` under `[mail]` replaces the list of subject words that a Gmail scan looks for. The generated file contains the default list.

Data is kept in `~/.local/share/purchases`, on macOS too. `XDG_CONFIG_HOME` and `XDG_DATA_HOME` are respected.

## Privacy

The ledger and store sessions stay on your computer. **Anyone who can read the data directory can use your saved store sessions**, so do not sync or share it. `purchases account logout STORE` deletes a store's session and keeps its purchases.

Some commands send data elsewhere:

| Command | What is sent |
|---|---|
| `enrich` | Product titles and category names, to your model provider and, with OMP, the provider of its `judge` model |
| `ask` | Your question and matching purchases, without seller, order number or links, to your model provider |
| `dedup` | Titles, prices, dates and shops of possible duplicates, without order numbers, to your model provider |
| `mail scan`, and `sync --all` after `mail add` | Senders, subjects and the start of matching emails, to your model provider and, with OMP, the provider of its `judge` model |
| `update photos` | Product image requests to store image hosts |
| `report` | Currency codes and date ranges, to [Frankfurter](https://frankfurter.dev) |

Text sent to a model is redacted first, using the settings above. Redaction matches patterns, so it can miss personal details.

## Use with an agent

Install the skills for your coding agents:

```bash
purchases skills install
```

This runs the [`skills`](https://github.com/vercel-labs/skills) command through `npx`. It downloads the latest skills from this repository, asks which agents to install them for, and replaces any installed skills with the same names. Add `--yes` to skip the questions. Run it again to update.

| Skill | Purpose |
|---|---|
| `purchases-search` | Answer questions about what you bought, when, where and for how much |
| `purchases-review-mail` | Check Gmail receipts against the ledger before importing them |
| `purchases-reclassify` | Change the category hierarchy and move existing items. Agents that support manual-only skills run it only when you ask for it by name |

If you installed these skills under their old names, remove the old copies:

```bash
npx skills remove review-purchases reclassify --global
```

The search skill uses `jq` and Python 3. Search results the agent reads go to the agent's own model provider, and the redaction settings above do not apply to them.

## Development

```bash
git config core.hooksPath .githooks   # scan for secrets with gitleaks
npm ci
cargo test
cargo clippy --all-targets -- -D warnings
npm test                              # store pages, in headless Chrome
```

Each store is read by one file, such as `src/rakuten.js`. The tests use sample pages and never contact a store.

`mise run check` runs all of these checks and the secret scan. It needs [mise](https://mise.jdx.dev), which installs the pinned Rust and release tools. Run `mise trust` once in the repository first.

### Release

Releasing needs [Jujutsu](https://jj-vcs.dev) (`jj`), an empty working-copy commit, and permission to push to `main`.

```bash
mise run changelog              # list changes since the last release
mise run bump minor --dry-run   # show the new version and its changelog entry
mise run bump minor             # or major, or patch
```

`bump` runs the checks, updates the version and `CHANGELOG.md`, and commits the result as `Release vX.Y.Z`. It then moves `main` to that commit, tags it, and **pushes both, along with any unpushed commits before it**. The changelog lists the first line of each commit. Add `--edit` to revise the entry before it is committed.

The pushed tag starts a GitHub Actions job that builds the macOS and Linux archives with GoReleaser. The job publishes them with that version's changelog entry as the release notes. To build the archives locally without publishing, run `mise run snapshot` on macOS.

If the job did not start for a tag, start it by hand:

```bash
gh workflow run release.yml -f tag=vX.Y.Z
```

## License

[MIT](LICENSE)
