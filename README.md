# Repost

Repost is a small, self-hosted publishing network. Every account can write,
follow, repost, and share. Posts are plain text. Links to YouTube, Vimeo,
and supported Imgur media render as embeds; Repost never fetches or hosts
those files itself. The UI has light and dark themes and needs no frontend build.

## Run

```sh
cargo install repost --locked
repost --help
repost
```

From a checkout, use `cargo run --locked -- --help`. Open
<http://localhost:8080>. The default database is `./repost.db`.

```sh
docker run --rm -p 127.0.0.1:8080:8080 \
  -v repost-data:/data ghcr.io/repost-rs/repost:latest
```

The image runs as UID `10001`. A bind-mounted directory must be writable by
that UID. Back up the SQLite database with SQLite's online backup API or
stop the server before copying it. Run one Repost instance per database
on local disk. For public installations set `REPOST_ORIGIN` to the exact
public HTTPS origin and terminate TLS at a reverse proxy, not at Repost.
Do not expose the cleartext backend publicly. Use conservative per-client
rate limits at the proxy (especially for registration, checkout and login);
Repost budgets authentication against the actual TCP peer, not `X-Forwarded-For`.

## Payments

Free publishing works without Payroof. Authors can offer a one-time
post unlock, or publish subscriber-only posts. Subscriptions grant access
for 30 days, include individually priced posts, and do not auto-renew.
Authors set prices in USD cents and must supply an EVM payout address before
charging. The asset actually received is determined at checkout.

1. Open a Payroof project and register a `confirmed` webhook for
   `https://your-repost.example/api/payroof`. Follow the
   [Payroof API guide](https://payroof.top/llms.txt) or
   [self-host Payroof](https://github.com/payroof/payroof).
2. Set `PAYROOF_PROJECT`, `PAYROOF_TOKEN`, and `PAYROOF_WEBHOOK_SECRET` on
   the server. The token only needs `references`; register the webhook with
   a separate credential. `PAYROOF_URL` defaults to `https://api.payroof.top`.
   Store credentials as deployment secrets, not in Git.
3. Configure the assets you accept and their rates in `REPOST_ASSETS`.
   Example **illustrative** quotes (not live market data):

   ```sh
   export REPOST_ASSETS='[
     {"id":"eip155:1/slip44:60","label":"Ethereum · ETH","decimals":18,"usd_cents":300000},
     {"id":"eip155:8453/slip44:60","label":"Base · ETH","decimals":18,"usd_cents":300000},
     {"id":"eip155:137/slip44:966","label":"Polygon · POL","decimals":18,"usd_cents":50},
     {"id":"eip155:42161/slip44:60","label":"Arbitrum · ETH","decimals":18,"usd_cents":300000},
     {"id":"eip155:56/slip44:714","label":"BNB Chain · BNB","decimals":18,"usd_cents":60000},
     {"id":"eip155:8453/erc20:0x833589fcd6edb6e08f4c7c32d4f71b54bda02913","label":"Base · USDC","decimals":6,"usd_cents":100}
   ]'
   ```

   `usd_cents` is the value of one whole token. Use the exact asset IDs
   reported by your Payroof configuration; it must watch the networks and
   ERC-20 contracts you offer. Repost supports Ethereum (1), Base (8453),
   Polygon (137), Arbitrum (42161), BNB Smart Chain (56), and Anvil (31337).
   Updating these fixed rates requires restarting Repost; open quotes keep
   their original amounts. The quote window is one hour. A correctly funded
   late payment can still be honored. Use a single transfer per order;
   underpayments, wrong assets, and duplicate payments require review.

### Referrals and payout operations

Sharing or reposting creates a stable opaque `/<slug>` URL associated with
the sharer and post. The browser's first recorded exposure wins, including
an earlier direct view with no referrer. Post unlocks are attributed per
post; a new subscription uses the first exposure to that author. Guest
attribution carries over when signing in on the same browser. Authors set
the mandatory referral share (1–50%, default 10%). Self referrals do not
count and renewal payments do not earn a second subscription commission.

Payroof is **watch-only**. Repost verifies signed confirmations and
atomically credits the author and referrer in the asset paid. It does not
have a spending key or send payouts automatically. Operate the wallet
backing your Payroof watch root and disclose your payout schedule to users:

```sh
repost --database repost.db payouts
repost --database repost.db record-payout ORDER_ID referrer 0xTRANSACTION_HASH
```

Reconcile the exported base-unit amounts against the original transfers,
sweep using the wallet and Payroof derivation paths, send funds to the
recorded payout addresses on the matching chains, and record each payout
only after verifying it on-chain. This CLI records bookkeeping, not proof
of settlement. Hold funds for referrers without a payout address, and
review exceptions in the export separately. Decide confirmation depth,
reorg handling, refunds, fees and any custody requirements before accepting
real payments. Keep spending keys outside Repost and Payroof.

## Check and release

```sh
cargo fmt --all -- --check
cargo test --locked --all-targets
python3 scripts/smoke.py
```

The smoke test uses Docker Compose to build Repost and start real Payroof
and Anvil services with disposable data. It sends both native ETH and a
local ERC-20 and checks that signed confirmation unlocks content and
credits the referrer. Use only its disposable test keys on Anvil.

CI checks Rust and the Docker smoke flow. A `v` tag matching the package
version triggers a GitHub Release with checksummed CLI archives, publishes
the AMD64/ARM64 container to GitHub Packages, and publishes to crates.io
when `CARGO_REGISTRY_TOKEN` is configured.
