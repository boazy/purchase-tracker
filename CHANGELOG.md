# Changelog


## [0.3.0](https://github.com/boazy/purchase-tracker/releases/tag/v0.3.0) - 2027-01-02

- Breaking: Group settings under [mail], [enrich] and [redact]
- Skip Gmail messages by sender domain or subject word


## [0.2.3](https://github.com/boazy/purchase-tracker/releases/tag/v0.2.3) - 2027-01-02

- Read several emails per request


## [0.2.2](https://github.com/boazy/purchase-tracker/releases/tag/v0.2.2) - 2027-01-02

- Let a judge model pick the emails worth reading
- Scan the visible text of HTML emails, not their styling


## [0.2.1](https://github.com/boazy/purchase-tracker/releases/tag/v0.2.1) - 2027-01-02

- Continue a Gmail backlog where the last scan stopped
- Skip order emails from registered stores when scanning Gmail
- Say that recent orders were checked, not read, after a regular sync
- Keep the last sync date when signing in to a store again
- Renew an expired Yahoo session during a sync instead of failing
- Allow starting the release job by hand for an existing tag


## [0.2.0](https://github.com/boazy/purchase-tracker/releases/tag/v0.2.0) - 2027-01-02

- License under MIT
- Release tagged versions with GoReleaser and bump them with mise
- Rename the review and reclassify skills and clarify when agents use each skill
- Browse, search and merge purchases in a local web app, with photos and statistics
- Enrich up to 500 items per run by default
- Enrich several batches at once
- Enrich in batches, with a judge model for categories
- Remove purchases by ID, and duplicates as judged by the configured LLM
- Keep enriching when the model returns a general category or a bad reply
- Add purchases found in mail directly to the ledger, or to a file with -o
- Search Gmail by date, subject keywords and filters before scanning
- Generate and show the config file with config generate and config show
- Keep scanning Gmail past an unreadable message and report the actual error
- Read Mercari orders after their pages finish loading
- Resume interrupted order lists and keep saved orders across sign-ins
- Keep Amazon and Mercari logins usable for sync and report why a sync failed
- Take the AliExpress currency from the order data and reload blank pages
- Skip Rakuten items the shop set to zero
- Read Amazon Fresh orders and never lose orders on incomplete Amazon pages
- Show live sync progress and keep it when a sync is interrupted
- Install the agent skills from GitHub with skills install
- Document the CLI and teach agents to search purchases
- Detect a completed store sign-in and save the session without a terminal prompt
- Keep password manager extensions in a persistent sign-in profile
- Run the store browser with the Chrome sandbox enabled
- Tell sign-in pages, human verification and store errors apart when a login fails
- Copy store cookies from Firefox containers
- Copy store cookies directly from installed browsers and drop the Ego backend
- Make mail scanning an explicit subcommand with a positional account
- Upgrade toml to 1.2
- Upgrade jiff to 1.1 and rusqlite to 0.44
- Group Gmail registration and access checks under mail
- Use Gmail thread IDs for receipt links and message IDs for deduplication
- Use imported desktop browser profiles for authenticated store sync
- Convert purchases with historical Frankfurter rates, cached by day and currency pair
- Keep store and Gmail links on reconciled purchases
- Report active merchandise separately from paid amounts and cancelled orders
- Support isolated OpenCode sessions in a persistent process
- Register store and Gmail accounts and schedule incremental sync via launchd or systemd
- Reconcile account-scoped Gmail and store evidence and checkpoint completed mail scans
- Collect AliExpress, Mercari, Shopify and Yahoo Shopping order lines
- Read Amazon regional and Rakuten orders across history filters and detail pages
- Persist isolated Chrome sessions and import explicit store cookie exports
- Keep reviewed Gmail purchases independent of the store history cutoff
- Teach agents to review purchases and migrate category trees safely
- Reuse isolated OMP and Pi RPC sessions for enrichment, analysis and Gmail review
- Import, search, reclassify and report purchases in an XDG SQLite ledger
- Seed an editable hierarchy for Japanese and international purchases
- Guard Git commits and pushes with gitleaks

