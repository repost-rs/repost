# Payment integration smoke

Run from the repository root with Docker and Docker Compose v2, Python 3.9+,
and at least 10 GiB free for image pulls and the Repost
build:

```sh
python3 scripts/smoke.py
# If the default loopback port 18081 is taken:
python3 scripts/smoke.py --repost-port 18082
```

This builds the repository's Dockerfile and runs Payroof 0.4.0 and Foundry Anvil
1.5.1 from pinned upstream images. The script deploys a six-decimal transfer
fixture on chain `31337`, starts Payroof in development mode, solves ALTCHA to
create a watch-only project, and registers Repost's confirmed webhook. Repost
shares Payroof's network namespace so it can use the allowed cleartext
**loopback** API without weakening its production HTTPS checks. All published
ports are bound to host loopback.

The smoke buys one paywalled post directly with native ETH and another using
the ERC-20 fixture after an anonymous first touch on a repost. It then purchases
a subscription and checks that the earlier referral is credited and a
subscribers-only post unlocks. It checks exact base-unit quotes, no unlock before
confirmation, confirmed orders and buyer-only access, and exact author/referrer
ledger entries. No fake Payroof, public-chain funds, or real credentials are
used. This tests ledger accounting, not payout execution.

Compose output and runtime failure details are captured in `.agent-logs/repost-smoke-*.log`,
outside the temporary config directory. The script
tears down its containers, network and volumes on normal exit, failure,
Ctrl-C or SIGTERM. If it is forcibly killed, use the project name from the
printed log filename (without the `.log` suffix) to identify
and remove only that run's Docker resources.

`SmokeToken.hex` is checked-in EVM creation bytecode; no Solidity compiler is
needed to run the smoke. To regenerate it after changing `SmokeToken.sol`, use
`solc 0.8.30+commit.73712a01`:

```sh
cd scripts
solc --optimize --evm-version paris --no-cbor-metadata --combined-json bin SmokeToken.sol \
  | python3 -c 'import json,sys,textwrap; print(textwrap.fill(json.load(sys.stdin)["contracts"]["SmokeToken.sol:SmokeToken"]["bin"], 96))' \
  > SmokeToken.hex
```

Upstream references: [local config](https://github.com/payroof/payroof/blob/v0.4.0/config/payroof.local.toml)
and [HTTP API](https://github.com/payroof/payroof/blob/v0.4.0/docs/http-api.md).
