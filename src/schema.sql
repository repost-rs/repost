CREATE TABLE IF NOT EXISTS users (
    id INTEGER PRIMARY KEY,
    handle TEXT NOT NULL UNIQUE,
    password_hash TEXT NOT NULL,
    bio TEXT NOT NULL DEFAULT '',
    commission_bps INTEGER NOT NULL DEFAULT 1000 CHECK(commission_bps BETWEEN 100 AND 5000),
    payout_address TEXT,
    payment_chains TEXT NOT NULL DEFAULT '[]',
    subscription_amounts TEXT NOT NULL DEFAULT '[]',
    withdrawal_minimums TEXT NOT NULL DEFAULT '[]',
    comments_enabled INTEGER NOT NULL DEFAULT 1 CHECK(comments_enabled IN (0, 1))
);
CREATE TABLE IF NOT EXISTS sessions (
    digest TEXT PRIMARY KEY,
    user_id INTEGER NOT NULL REFERENCES users(id),
    expires_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS sessions_expiry ON sessions(expires_at);
CREATE TABLE IF NOT EXISTS posts (
    id INTEGER PRIMARY KEY,
    author_id INTEGER NOT NULL REFERENCES users(id),
    body TEXT NOT NULL,
    subscribers_only INTEGER NOT NULL DEFAULT 0 CHECK(subscribers_only IN (0, 1)),
    payment_amounts TEXT NOT NULL DEFAULT '[]',
    comments_enabled INTEGER NOT NULL DEFAULT 1 CHECK(comments_enabled IN (0, 1)),
    created_at INTEGER NOT NULL,
    CHECK(NOT subscribers_only OR payment_amounts = '[]')
);
CREATE INDEX IF NOT EXISTS posts_author ON posts(author_id, id DESC);
CREATE TABLE post_comments (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    post_id INTEGER NOT NULL REFERENCES posts(id) ON DELETE CASCADE,
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    body TEXT NOT NULL CHECK(length(body) BETWEEN 1 AND 1000 AND instr(body, char(0)) = 0),
    created_at INTEGER NOT NULL,
    -- Retain the target ID, not its content, if its comment is hard-deleted.
    reply_to_id INTEGER CHECK(reply_to_id > 0 AND reply_to_id < id)
);
CREATE INDEX post_comments_post ON post_comments(post_id, id DESC);
CREATE INDEX post_comments_user ON post_comments(user_id);

-- Hard deletion does not refund a write in the rolling spam window.
CREATE TABLE post_comment_writes (
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    post_id INTEGER REFERENCES posts(id) ON DELETE SET NULL,
    body_digest BLOB NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE INDEX post_comment_writes_user ON post_comment_writes(user_id, created_at);
CREATE INDEX post_comment_writes_age ON post_comment_writes(created_at);
CREATE INDEX post_comment_writes_post ON post_comment_writes(post_id);
CREATE TABLE IF NOT EXISTS links (
    slug TEXT PRIMARY KEY,
    post_id INTEGER NOT NULL REFERENCES posts(id),
    owner_id INTEGER NOT NULL REFERENCES users(id),
    UNIQUE(post_id, owner_id)
);
CREATE INDEX IF NOT EXISTS links_owner ON links(owner_id, post_id);
CREATE TABLE IF NOT EXISTS reposts (
    user_id INTEGER NOT NULL REFERENCES users(id),
    post_id INTEGER NOT NULL REFERENCES posts(id),
    created_at INTEGER NOT NULL,
    PRIMARY KEY(user_id, post_id)
);
CREATE TABLE IF NOT EXISTS follows (
    follower_id INTEGER NOT NULL REFERENCES users(id),
    author_id INTEGER NOT NULL REFERENCES users(id),
    PRIMARY KEY(follower_id, author_id),
    CHECK(follower_id != author_id)
);
CREATE TABLE IF NOT EXISTS subscriptions (
    user_id INTEGER NOT NULL REFERENCES users(id),
    author_id INTEGER NOT NULL REFERENCES users(id),
    expires_at INTEGER NOT NULL,
    PRIMARY KEY(user_id, author_id)
);
CREATE TABLE IF NOT EXISTS purchases (
    user_id INTEGER NOT NULL REFERENCES users(id),
    post_id INTEGER NOT NULL REFERENCES posts(id),
    PRIMARY KEY(user_id, post_id)
);
CREATE TABLE IF NOT EXISTS touches (
    id INTEGER PRIMARY KEY,
    actor TEXT NOT NULL,
    scope TEXT NOT NULL CHECK(scope IN ('author', 'post')),
    target INTEGER NOT NULL,
    referrer_id INTEGER REFERENCES users(id),
    created_at INTEGER NOT NULL,
    UNIQUE(actor, scope, target)
);
CREATE INDEX IF NOT EXISTS touches_age ON touches(created_at) WHERE actor LIKE 'v:%';
CREATE TABLE IF NOT EXISTS orders (
    id TEXT PRIMARY KEY,
    buyer_id INTEGER NOT NULL REFERENCES users(id),
    author_id INTEGER NOT NULL REFERENCES users(id),
    post_id INTEGER REFERENCES posts(id),
    kind TEXT NOT NULL CHECK(kind IN ('subscription', 'post')),
    chain TEXT NOT NULL,
    asset TEXT NOT NULL,
    amount TEXT NOT NULL,
    address TEXT,
    author_address TEXT NOT NULL,
    referrer_id INTEGER REFERENCES users(id),
    referrer_address TEXT,
    commission_bps INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending' CHECK(status IN ('pending', 'confirmed')),
    confirmed_at INTEGER,
    CHECK((kind = 'post') = (post_id IS NOT NULL))
);
CREATE INDEX IF NOT EXISTS orders_buyer ON orders(buyer_id, created_at DESC);
CREATE TABLE IF NOT EXISTS webhook_events (
    id TEXT PRIMARY KEY,
    received_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS confirmed_transfers (
    id TEXT PRIMARY KEY,
    order_id TEXT NOT NULL REFERENCES orders(id),
    chain TEXT NOT NULL,
    asset TEXT NOT NULL,
    address TEXT NOT NULL,
    amount TEXT NOT NULL,
    disposition TEXT NOT NULL CHECK(disposition IN ('applied', 'review')),
    received_at INTEGER NOT NULL
);
CREATE TABLE withdrawals (
    id TEXT PRIMARY KEY,
    user_id INTEGER NOT NULL REFERENCES users(id),
    asset TEXT NOT NULL,
    payout_address TEXT NOT NULL,
    gross TEXT NOT NULL,
    service_fee TEXT NOT NULL,
    network_fee TEXT NOT NULL,
    net TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending' CHECK(status IN ('pending', 'paid', 'cancelled')),
    tx_hash TEXT,
    settled_at INTEGER
);
CREATE INDEX withdrawals_user ON withdrawals(user_id, created_at DESC);
CREATE INDEX withdrawals_pending ON withdrawals(created_at) WHERE status='pending';
CREATE UNIQUE INDEX withdrawals_tx ON withdrawals(substr(asset,1,instr(asset,'/')-1),lower(tx_hash))
WHERE tx_hash IS NOT NULL;
CREATE TABLE IF NOT EXISTS earnings (
    order_id TEXT NOT NULL REFERENCES orders(id),
    user_id INTEGER NOT NULL REFERENCES users(id),
    role TEXT NOT NULL CHECK(role IN ('author', 'referrer')),
    asset TEXT NOT NULL,
    amount TEXT NOT NULL,
    payout_address TEXT,
    payout_tx TEXT,
    withdrawal_id TEXT REFERENCES withdrawals(id),
    PRIMARY KEY(order_id, role)
);
CREATE INDEX IF NOT EXISTS earnings_user ON earnings(user_id);
CREATE INDEX earnings_available ON earnings(user_id, asset, payout_address)
WHERE withdrawal_id IS NULL AND payout_tx IS NULL;
CREATE INDEX earnings_withdrawal ON earnings(withdrawal_id) WHERE withdrawal_id IS NOT NULL;
