#!/usr/bin/env python3
"""Run the Repost payment smoke against the released Payroof server and Anvil."""

import argparse
import base64
import hashlib
import http.cookiejar
import json
import os
from pathlib import Path
import re
import secrets
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request


SCRIPTS = Path(__file__).resolve().parent
ROOT = SCRIPTS.parent
CHAIN = "eip155:31337"
ETH = CHAIN + "/slip44:60"
PROJECT = "repost-smoke"
BPS = 2500
# $2,000 / ETH and $1 / token, both for $2 posts.
PRICE_CENTS = 200
ETH_AMOUNT = 10**15
TOKEN_AMOUNT = 2_000_000


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def b64(data):
    return base64.urlsafe_b64encode(data).decode().rstrip("=")


class Client:
    def __init__(self, origin, browser=False):
        self.origin = origin
        self.headers = {"Origin": origin} if browser else {}
        self.opener = urllib.request.build_opener(
            urllib.request.ProxyHandler({}),
            urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar()),
        )

    def request(self, method, path, body=None, plain=False):
        headers = self.headers.copy()
        if body is not None:
            headers["Content-Type"] = "application/json"
            body = json.dumps(body).encode()
        req = urllib.request.Request(self.origin + path, body, headers, method=method)
        try:
            with self.opener.open(req, timeout=5) as response:
                data = response.read().decode()
        except urllib.error.HTTPError as error:
            raise RuntimeError(
                f"{method} {self.origin}{path}: HTTP {error.code}: "
                f"{error.read(1000).decode(errors='replace')}"
            ) from error
        return data if plain else (json.loads(data) if data else None)

    def get(self, path):
        return self.request("GET", path)

    def post(self, path, body=None):
        return self.request("POST", path, body)


def wait_for(description, check, seconds=45, interval=0.5):
    deadline = time.monotonic() + seconds
    last = None
    while time.monotonic() < deadline:
        try:
            if result := check():
                return result
        except (RuntimeError, OSError) as error:
            last = error
        time.sleep(interval)
    raise RuntimeError(f"timed out waiting for {description}" + (f": {last}" if last else ""))


def rpc(client, method, *params):
    reply = client.post("/", {"jsonrpc": "2.0", "id": 1, "method": method, "params": params})
    require("error" not in reply, f"Anvil {method}: {reply.get('error')}")
    return reply["result"]


def send(client, **transaction):
    tx = rpc(client, "eth_sendTransaction", transaction)
    receipt = wait_for(
        f"Anvil transaction receipt {tx}",
        lambda: rpc(client, "eth_getTransactionReceipt", tx),
        seconds=10, interval=0.2,
    )
    require(receipt["status"] == "0x1", f"Anvil transaction reverted: {tx}")
    return receipt


def token_bytecode():
    return "0x" + bytes.fromhex((SCRIPTS / "SmokeToken.hex").read_text()).hex()


def write_payroof_config(path, token_id, origin):
    path.write_text(f"""\
bind = "0.0.0.0:8080"
origin = "{origin}"
database = "sqlite:///data/payroof.sqlite"
development = true

[[chains]]
id = "{CHAIN}"
name = "Anvil"
rpc = "http://anvil:8545"
confirmations = 2
start_height = 0
poll_interval_ms = 250

[[chains.assets]]
id = "{ETH}"
kind = "native"
symbol = "ETH"
decimals = 18

[[chains.assets]]
id = "{token_id}"
kind = "erc20"
symbol = "SMOKE"
decimals = 6
""")
    path.chmod(0o644)  # The official image runs as an unprivileged user.


def solve_altcha(challenge):
    params = challenge["parameters"]
    require(params["algorithm"] == "PBKDF2/SHA-256", "unexpected Payroof ALTCHA algorithm")
    nonce, salt, prefix = map(bytes.fromhex, (params["nonce"], params["salt"], params["keyPrefix"]))
    for counter in range(5000):
        key = hashlib.pbkdf2_hmac(
            "sha256", nonce + counter.to_bytes(4, "big"), salt, params["cost"], params["keyLength"],
        )
        if key.startswith(prefix):
            return {"challenge": challenge, "solution": {"counter": counter, "derivedKey": key.hex()}}
    raise RuntimeError("no Payroof ALTCHA proof found within the local release's counter bound")


def create_project(payroof):
    challenge = payroof.get("/v1/altcha?purpose=project")
    project = payroof.post("/v1/projects", {
        "project": PROJECT,
        "recovery_key": {
            "algorithm": "ed25519",
            # RFC 8032 test public key; never use it in a real project.
            "public_key": b64(bytes.fromhex("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a")),
        },
        "watch_roots": [{
            "family": "eip155",
            "path": "m/44'/60'/0'/1",
            "key": {
                "algorithm": "bip32-secp256k1",
                # Same valid SEC1 fixture as Payroof upstream's API tests.
                "public_key": b64(bytes.fromhex("0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")),
                "chain_code": b64(secrets.token_bytes(32)),
            },
        }],
        "altcha": solve_altcha(challenge),
    })
    payroof.headers["Authorization"] = f"Bearer {project['token']}"
    return project["token"]


class Stack:
    def __init__(self, workdir, port):
        # tempfile's suffix can contain underscores. Compose permits them in
        # project names, but its auto-generated image reference does not.
        self.project = workdir.name.replace("_", "-")
        self.command = [
            "docker", "compose", "-f", str(SCRIPTS / "compose.smoke.yaml"), "-p", self.project,
        ]
        self.log = ROOT / ".agent-logs" / f"{self.project}.log"
        self.config = workdir / "payroof.toml"
        self.env = os.environ | {
            "SMOKE_PAYROOF_CONFIG": str(self.config),
            "SMOKE_REPOST_PORT": str(port),
            "SMOKE_ALTCHA_KEY": secrets.token_hex(32),
            "SMOKE_CURSOR_KEY": secrets.token_hex(32),
            "SMOKE_MASTER_KEY": secrets.token_hex(32),
            "SMOKE_PAYROOF_TOKEN": "",
            "SMOKE_WEBHOOK_SECRET": "",
            "SMOKE_ASSETS": "[]",
        }

    def compose(self, *args):
        with self.log.open("a") as log:
            print(f"\n$ docker compose {' '.join(args)}", file=log, flush=True)
            proc = subprocess.run(
                self.command + list(args), env=self.env, cwd=ROOT, stdout=log,
                stderr=subprocess.STDOUT, timeout=900 if "--build" in args else 180,
            )
        require(proc.returncode == 0, f"docker compose {' '.join(args)} failed; see {self.log}")

    def origin(self, service, port):
        result = subprocess.run(
            self.command + ["port", service, str(port)], env=self.env, cwd=ROOT,
            check=True, capture_output=True, text=True, timeout=10,
        )
        return "http://" + result.stdout.strip()


def account(browser, handle, payout=None, subscription_price=0):
    credentials = {"handle": handle, "password": "test-only-" + secrets.token_hex(12)}
    browser.post("/api/register", credentials)
    browser.post("/api/login", credentials)
    if payout:
        browser.request("PUT", "/api/settings", {
            "bio": "", "subscription_price": subscription_price,
            "commission_bps": BPS, "payout_address": payout,
        })
    return browser


def ledger_entry(order, asset, amount, payout, role):
    return {
        "order_id": order["id"], "asset": asset, "amount": str(amount),
        "payout_address": payout, "role": role,
    }


def pay(anvil, payroof, browser, anonymous, sender, slug, body, asset, expected, *,
        token=None, subscription_target=None):
    path = f"/api/posts/{slug}"
    require(browser.get(path)["body"] is None, "paid post is exposed before checkout")
    order = browser.post("/api/checkout", {
        "kind": "subscription" if subscription_target else "post",
        "target": subscription_target or slug,
        "asset": asset,
    })
    require(order["status"] == "pending", "checkout was not pending")
    require(order["asset"] == asset and order["chain"] == CHAIN, "checkout quoted the wrong asset or chain")
    require(order["amount"] == str(expected), f"wrong quote for {asset}: {order['amount']}")
    require(re.fullmatch(r"0x[0-9a-fA-F]{40}", order["address"] or ""), "invalid checkout address")

    confirmed_paths = f"/v1/projects/{PROJECT}/paths?scope=confirmed"
    before = payroof.request("GET", confirmed_paths, plain=True).splitlines()
    if token:
        # ERC-20 transfer(address,uint256), using exact base units.
        calldata = "0xa9059cbb" + order["address"][2:].rjust(64, "0") + f"{expected:064x}"
        receipt = send(anvil, **{"from": sender}, to=token, data=calldata)
        require(receipt["logs"], "ERC-20 transfer did not emit a log")
    else:
        receipt = send(anvil, **{"from": sender}, to=order["address"], value=hex(expected))

    order_path = f"/api/orders/{order['id']}"
    # Instant mining advances only one block, so depth 2 cannot be reached before evm_mine.
    time.sleep(1)
    require(browser.get(order_path)["status"] == "pending", "order settled before confirmation")
    require(browser.get(path)["body"] is None, "unconfirmed transfer unlocked the post")
    rpc(anvil, "evm_mine")
    wait_for(
        "Payroof's confirmed transfer",
        lambda: len(payroof.request("GET", confirmed_paths, plain=True).splitlines()) == len(before) + 1,
        seconds=12, interval=2,  # The public endpoint limits listings to 30 requests/minute.
    )
    wait_for("confirmed Payroof webhook to unlock Repost", lambda: browser.get(path)["body"] == body)
    status = browser.get(order_path)["status"]
    require(status == "confirmed", f"unlocked post but order status was {status!r}")
    require(anonymous.get(path)["body"] is None, "payment unlocked the post for an unrelated visitor")
    print(f"{asset}: confirmed order {order['id']} from {receipt['transactionHash']}", flush=True)
    return order


def smoke(stack, origin):
    stack.config.touch()
    stack.compose("up", "-d", "anvil")
    anvil = Client(stack.origin("anvil", 8545))
    wait_for("Anvil chain 31337", lambda: rpc(anvil, "eth_chainId") == hex(31337))
    sender, author_payout, referrer_payout, *_ = [a.lower() for a in rpc(anvil, "eth_accounts")]
    token = send(anvil, **{"from": sender}, data=token_bytecode())["contractAddress"].lower()
    token_id = f"{CHAIN}/erc20:{token}"

    write_payroof_config(stack.config, token_id, "http://payroof:8080")
    stack.compose("up", "-d", "payroof")
    payroof = Client(stack.origin("payroof", 8080))
    wait_for("Payroof scanner and delivery readiness", lambda: payroof.get("/readyz")["ready"])
    stack.env["SMOKE_PAYROOF_TOKEN"] = create_project(payroof)
    stack.env["SMOKE_ASSETS"] = json.dumps([
        {"id": ETH, "label": "ETH", "chain": CHAIN, "decimals": 18, "usd_cents": 200_000},
        {"id": token_id, "label": "SMOKE", "chain": CHAIN, "decimals": 6, "usd_cents": 100},
    ])
    webhook = payroof.post(f"/v1/projects/{PROJECT}/webhooks", {
        "url": "http://127.0.0.1:8081/api/payroof",
        "events": ["confirmed"],
    })
    stack.env["SMOKE_WEBHOOK_SECRET"] = webhook["secret"]
    stack.compose("up", "-d", "--build", "repost")
    repost = Client(origin)
    wait_for("Repost HTTP server", lambda: repost.request("GET", "/healthz", plain=True).strip() == "ok")

    author_handle = "smokeauthor"
    author = account(Client(origin, browser=True), author_handle, author_payout, PRICE_CENTS)
    referrer = account(Client(origin, browser=True), "smokereferrer", referrer_payout)
    eth_body, token_body = "Direct native payment", "Referral token payment"
    subscriber_body = "Subscribers only"
    native_slug = author.post("/api/posts", {"body": eth_body, "price": PRICE_CENTS})["slug"]
    token_slug = author.post("/api/posts", {"body": token_body, "price": PRICE_CENTS})["slug"]
    subscription_slug = author.post("/api/posts", {
        "body": subscriber_body, "price": 0, "subscribers_only": True,
    })["slug"]
    referral = referrer.post(f"/api/posts/{token_slug}/repost")["slug"]
    require(referral != token_slug, "expected a separate referral link")
    # First touch is anonymous, then merged at registration. Buying from the
    # original link later must not overwrite that earlier referral attribution.
    buyer = Client(origin, browser=True)
    referred_post = buyer.get(f"/api/posts/{referral}")
    require(referred_post["reposted_by"] == "smokereferrer", "wrong repost owner")
    require(referred_post["body"] is None, "referral exposed the paid post anonymously")
    account(buyer, "smokebuyer")

    expect_author = ledger_entry(
        pay(anvil, payroof, buyer, repost, sender, native_slug, eth_body, ETH, ETH_AMOUNT),
        ETH, ETH_AMOUNT, author_payout, "author",
    )
    order = pay(
        anvil, payroof, buyer, repost, sender, token_slug, token_body, token_id, TOKEN_AMOUNT, token=token,
    )
    commission = TOKEN_AMOUNT * BPS // 10_000
    expect_split = ledger_entry(order, token_id, TOKEN_AMOUNT - commission, author_payout, "author")
    expect_referrer = ledger_entry(order, token_id, commission, referrer_payout, "referrer")
    require(buyer.get(f"/api/posts/{referral}")["body"] == token_body, "repost stayed locked")

    profile = f"/api/users/{author_handle}"
    require(buyer.get(profile)["subscribed"] is False, "post purchases also granted a subscription")
    subscription = pay(
        anvil, payroof, buyer, repost, sender, subscription_slug, subscriber_body, ETH, ETH_AMOUNT,
        subscription_target=author_handle,
    )
    require(buyer.get(profile)["subscribed"] is True, "paid subscription not reflected in profile")
    commission = ETH_AMOUNT * BPS // 10_000
    subscription_author = ledger_entry(subscription, ETH, ETH_AMOUNT - commission, author_payout, "author")
    subscription_referrer = ledger_entry(subscription, ETH, commission, referrer_payout, "referrer")
    for label, client, expected in (
        ("author", author, [subscription_author, expect_split, expect_author]),
        ("referrer", referrer, [subscription_referrer, expect_referrer]),
        ("buyer", buyer, []),
    ):
        actual = client.get("/api/earnings")
        require(actual == expected, f"incorrect {label} ledger: expected {expected}; got {actual}")


def preflight(port):
    blockers = []
    gib = shutil.disk_usage(ROOT).free / (1024**3)
    if gib < 10:
        blockers.append(f"{gib:.2f} GiB available at {ROOT}; need at least 10 GiB before Docker builds")
    try:
        result = subprocess.run(
            ["docker", "info", "--format", "{{.ServerVersion}}"],
            capture_output=True, text=True, timeout=10,
        )
        if result.returncode != 0:
            blockers.append(result.stderr.strip() or "Docker daemon unavailable")
    except (OSError, subprocess.TimeoutExpired) as error:
        blockers.append(f"Docker daemon check failed: {error}")
    if not (ROOT / "Dockerfile").is_file():
        blockers.append("repository Dockerfile is missing")
    require(1024 <= port <= 65535, "--repost-port must be between 1024 and 65535")
    require(not blockers, "\n".join(blockers))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repost-port", type=int, default=18081, help="loopback port (default: 18081)")
    args = parser.parse_args()
    preflight(args.repost_port)

    logdir = ROOT / ".agent-logs"
    logdir.mkdir(exist_ok=True)
    # Lowercase Compose project name; distinct volumes and networks on each run.
    with tempfile.TemporaryDirectory(prefix="repost-smoke-" + secrets.token_hex(6) + "-", dir=logdir) as directory:
        stack = Stack(Path(directory), args.repost_port)
        print(f"Smoke logs: {stack.log}", flush=True)
        try:
            smoke(stack, f"http://127.0.0.1:{args.repost_port}")
        except BaseException as error:
            with stack.log.open("a") as log:
                print(f"\n{type(error).__name__}: {error}", file=log)
            raise
        finally:
            already_failed = sys.exc_info()[0] is not None
            cleanup_errors = []
            for cmd in (("logs", "--no-color"), ("down", "--volumes", "--remove-orphans")):
                try:
                    stack.compose(*cmd)
                except (RuntimeError, OSError, subprocess.SubprocessError) as error:
                    cleanup_errors.append(str(error))
            if already_failed:
                for error in cleanup_errors:
                    print(error, file=sys.stderr)
            else:
                require(not cleanup_errors, "\n".join(cleanup_errors))
    print("PASS: ETH, ERC-20, confirmation, isolated post/subscription unlocks and referral ledger")


if __name__ == "__main__":
    # Run cleanup on SIGTERM as well as Ctrl-C (not on an uncatchable SIGKILL).
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(130))
    try:
        main()
    except (RuntimeError, OSError, subprocess.SubprocessError, KeyError, ValueError) as error:
        print(f"Smoke failed: {error}", file=sys.stderr)
        sys.exit(1)
