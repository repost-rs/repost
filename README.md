# Repost

Repost is a small, self-hosted publishing network. Every account can write,
follow, repost, share, and join discussions on posts they can read. A paywall
also protects the discussion. Posts and comments are plain text. Repost never
fetches or hosts third-party files. The editor includes local drafts, a reader
preview, and image/video link insertion. Theme, accent, font, reading size,
and feed spacing are saved on the current device. No frontend build is needed.

![Repost’s Discover feed with the editorial navigation, reading room, and a locked post](docs/repost.webp)

## Run

```sh
cargo install repost --locked
repost --help
repost
```

To run the current checkout and test without touching your existing database:

```sh
cargo run --locked -- --listen 127.0.0.1:8080 \
  --origin http://localhost:8080 --database repost-dev.db
```

Open <http://localhost:8080>. Free publishing, appearance settings, and
the editor work without Payroof. Register, open **Write**, and use
**Add image** or **Add video** to try embeds.

### Images and videos

- Paste YouTube, Vimeo, Imgur, or supported Unsplash URLs as before.
- Use a public **Google Drive** file link, an embeddable **MEGA** file link,
  or a **OneDrive** URL generated with **Embed**. Readers can opt in to
  the provider’s preview or open the original.
- **pCloud** public-folder direct media URLs (`filedn.com` / `filedn.eu`)
  support inline images and videos. Ordinary pCloud shares, **Proton Drive**
  shares, and OneDrive short links open as provider cards; those share
  viewers or links don’t provide a supported inline preview.

Sharing permissions still apply. Test a link signed out before publishing
it; a link that works only in your own drive account may not work for readers.

If you see `The request origin is not allowed`, use the exact browser URL
set by `--origin` (or `REPOST_ORIGIN`), including scheme, host, and port.
For example, if you open <http://127.0.0.1:8080>, set
`--origin http://127.0.0.1:8080`. Use the same address throughout testing;
`localhost` and `127.0.0.1` do not share browser cookies. CLI requests that
write must also send that `Origin` header:

```sh
curl -fsS -X POST http://localhost:8080/api/register \
  -H 'Origin: http://localhost:8080' -H 'Content-Type: application/json' \
  -d '{"handle":"localwriter","password":"local-demo-only-change-it"}'
```

The default database without `--database` is `./repost.db`.
Back up your database before upgrading. Repost 0.3.0 automatically migrates
the 0.2.0 schema (version 5); older schemas still require a fresh database.

```sh
docker run --rm -p 127.0.0.1:8080:8080 \
  -v repost-data:/data ghcr.io/repost-rs/repost:latest
```

The Alpine image runs as UID `10001`. A bind-mounted directory must be writable by
that UID. Back up the SQLite database with SQLite's online backup API or
stop the server before copying it. Run one Repost instance per database
on local disk. For public installations set `REPOST_ORIGIN` to the exact
public HTTPS origin and terminate TLS at a reverse proxy, not at Repost.
Do not expose the cleartext backend publicly. Use conservative per-client
rate limits at the proxy (especially for registration, checkout and login);
Repost budgets authentication against the actual TCP peer, not `X-Forwarded-For`.

## Configure an instance

Start with the commented [example configuration](repost.example.toml):

```sh
cp repost.example.toml repost.toml
cargo run --locked -- --config repost.toml
```

Repost automatically loads `./repost.toml` if it exists. Set `--config` or
`REPOST_CONFIG` to select another file. Explicit CLI arguments override the
environment, then TOML, then built-in defaults. Relative TOML paths are
resolved beside that file. Configuration is read at startup; restart after
changing it.

Use `[site]` to give your instance a name, tagline, description, default
appearance, optional PNG/WebP logo, and a CSS override. The override is
served from Repost and loaded after the built-in styles; see
[`repost.example.css`](repost.example.css). Readers can still save their own
appearance preferences. Keep real credentials out of Git. In Docker mount
the configuration read-only, set `REPOST_CONFIG` to the mounted path, and
point `server.database` to a writable path under `/data`.

## Payments

Free publishing works without Payroof. Authors can offer a one-time
post unlock, or publish subscriber-only posts. Subscriptions grant access
for 30 days, include individually priced posts, and do not auto-renew.
Authors choose accepted networks in **Settings → Payments**, supply an EVM
payout address, and set exact amounts in the tokens they want to offer. Set
subscription prices in Settings and one-time prices while composing; use
**Edit prices** on a post to change them. A blank token price is not offered
to buyers. Disabling a network removes it from new checkout options without
revoking prior purchases. Repost does not convert between tokens or set rates.

Blockchain payments are enabled by default, but a plain `repost` start
without Payroof credentials serves free publishing and does not start,
contact, or configure payment services. Set `[blockchain] enabled = false`
in TOML, `REPOST_BLOCKCHAIN_ENABLED=false`, or pass
`--blockchain-enabled false` to disable checkout and Payroof confirmations,
even when credentials are present. Do not disable confirmations while
payments are in flight.

### Test locally with Anvil

Run the disposable paid development stack from the repository root with Docker,
Docker Compose, Python and at least 10 GiB free for the build and images:

```sh
python3 scripts/smoke.py --serve
```

It starts real Payroof and Anvil (chain `31337`), configures a disposable
watch-only project and signed webhook, and prints the Repost URL and Anvil RPC
URL. Only loopback ports are exposed. It does not use your local database or
production credentials. Anvil ETH is the default catalog when both the HTTP
browser origin and the configured, credentialed Payroof API are on loopback
and no catalog was set. `REPOST_ASSETS='[]'` (or top-level `assets = []` in
TOML) opts out of that catalog without turning off webhooks.

1. In Repost, register an author. Under **Settings → Payments**, select
   **Anvil** and enter the printed test payout address. Publish a post priced at
   **0.001 ETH** on Anvil.
2. In a separate browser profile or private window, register a buyer, open
   the post and start checkout. Send the exact quote to the checkout address.
   With Foundry's `cast`, use the values printed by the script and shown at checkout:

   ```sh
   cast send --rpc-url "$ANVIL_RPC" --unlocked --from "$TEST_SENDER" \
     "$CHECKOUT_ADDRESS" --value 0.001ether
   cast rpc --rpc-url "$ANVIL_RPC" evm_mine
   ```

3. Wait for Payroof to deliver the confirmation, then check that the buyer
   can read the post. Stop the stack with Enter or Ctrl-C to discard its data.
   Never use an Anvil account or its keys with real funds.

### Configure real payments

1. Open a Payroof project and register a `confirmed` webhook for
   `https://your-repost.example/api/payroof`. Follow the
   [Payroof API guide](https://payroof.top/llms.txt) or
   [self-host Payroof](https://github.com/payroof/payroof).
2. Set `PAYROOF_PROJECT`, `PAYROOF_TOKEN`, and `PAYROOF_WEBHOOK_SECRET` on
   the server. The token only needs `references`; register the webhook with
   a separate credential. `PAYROOF_URL` defaults to `https://api.payroof.top`.
   Store credentials as deployment secrets, not in Git.
3. Configure the catalog of network/token pairs in `REPOST_ASSETS`:

   ```sh
   export REPOST_ASSETS='[
     {"id":"eip155:1/slip44:60","label":"ETH","decimals":18},
     {"id":"eip155:8453/slip44:60","label":"ETH","decimals":18},
     {"id":"eip155:137/slip44:966","label":"POL","decimals":18},
     {"id":"eip155:42161/slip44:60","label":"ETH","decimals":18},
     {"id":"eip155:56/slip44:714","label":"BNB","decimals":18},
     {"id":"eip155:8453/erc20:0x833589fcd6edb6e08f4c7c32d4f71b54bda02913","label":"USDC","decimals":6}
   ]'
   ```

   Use the exact asset IDs reported by Payroof; it must watch the networks and
   ERC-20 contracts you offer. Repost accepts EVM networks from this catalog,
   including Ethereum, Base, Polygon, Arbitrum, and BNB Smart Chain. Public
   instances never receive the default Anvil catalog or any test credentials.
   Already-issued quotes keep their original amounts and destinations. The
   quote window is one hour. A correctly funded
   late payment can still be honored. Use a single transfer per order;
   underpayments, wrong assets, and duplicate payments require review.

### Discussions

Signed-in readers can reply directly to a comment without leaving the post.
Post authors can remove any comment on their posts or close comments on one
post or all their posts. Closing a discussion leaves existing comments and
replies visible to readers with access. Commenters can remove their own
comments; replies from other readers are not deleted with the parent.
The server limits repeated submissions and applies an account-wide rate
limit that is not reset by deleting comments. Set both limits in
`[moderation]` in the TOML file.

### Referrals and withdrawals

Sharing or reposting creates a stable opaque `/<slug>` URL associated with
the sharer and post. New post and referral IDs use 20 case-sensitive letters
and digits, so the whole ID can be selected with a double-click. The ID space
has `62^20` possibilities; SQLite enforces uniqueness and Repost retries
collisions. Existing links keep working unchanged. The browser's first
recorded exposure wins, including an earlier direct view with no referrer.
Post unlocks are attributed per post; a new subscription uses the first
exposure to that author. Guest attribution carries over when signing in on
the same browser. Authors set
the mandatory referral share (1–50%, default 10%). Self referrals do not
count and renewal payments do not earn a second subscription commission.

Payroof is **watch-only**. Repost verifies signed confirmations and credits
the author and referrer in the asset paid. Configure per-token
`[[withdrawals]]` policies in TOML or set `REPOST_WITHDRAWALS` to the
equivalent JSON array. Each policy has an asset ID, a minimum gross balance,
a service fee in basis points, and an estimated network fee in token base
units. Authors can raise their minimums in Settings. Earnings must reach
the effective minimum for the same token and payout address.

The withdrawal confirmation shows the gross amount, both deductions, and
the exact net payout. The service fee rounds up to the next base unit and
the network fee is a fixed estimate deducted in the same token. The
operator still pays actual gas in the network’s native coin, even for an
ERC-20 transfer. Requests reserve an entire eligible balance; queued fees
and the destination do not change when settings change.

```sh
repost --config repost.toml payouts
repost --config repost.toml record-withdrawal WITHDRAWAL_ID 0xTRANSACTION_HASH
```

Reconcile the queue, sweep using your wallet and Payroof derivation paths,
then send **net** to the recorded address on the matching chain. Verify the
recipient, token, amount, and confirmation on-chain before recording the
transaction. Repost has no spending key and the CLI does not verify or send
transfers. Use one settlement operator or mutually exclusive processing
to avoid sending the same request twice, and reconcile before retrying
after an interruption. Only cancel requests you have **never** broadcast:

```sh
repost --config repost.toml cancel-withdrawal WITHDRAWAL_ID --confirm-not-broadcast
```

Assets without a withdrawal policy cannot be withdrawn.
Keep the same configuration when serving and settling.
Hold earnings without a payout address and review exceptions separately.
Decide confirmation depth, reorg handling, refunds, fees and any custody
requirements before accepting real payments.

## Check and release

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
node --test scripts/*.test.cjs
python3 scripts/smoke.py
```

The smoke test uses Docker Compose to build Repost and start real Payroof
and Anvil with disposable data. It pays in ETH and a local ERC-20, checks
unlocks and referral credits, requests withdrawals, sends the fee-adjusted
net amounts on-chain, and records the transaction hashes. Use only its
disposable test keys on Anvil.

CI checks Rust and the Docker smoke flow. A `v` tag matching the package
version triggers a GitHub Release with checksummed CLI archives, publishes
the AMD64/ARM64 container to GitHub Packages, and publishes to crates.io
when `CARGO_REGISTRY_TOKEN` is configured.
