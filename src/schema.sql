CREATE TABLE IF NOT EXISTS users (
    id INTEGER PRIMARY KEY,
    handle TEXT NOT NULL UNIQUE,
    password_hash TEXT NOT NULL,
    bio TEXT NOT NULL DEFAULT '',
    subscription_price INTEGER NOT NULL DEFAULT 0 CHECK(subscription_price BETWEEN 0 AND 100000000),
    commission_bps INTEGER NOT NULL DEFAULT 1000 CHECK(commission_bps BETWEEN 100 AND 5000),
    payout_address TEXT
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
    price INTEGER NOT NULL CHECK(price BETWEEN 0 AND 100000000),
    subscribers_only INTEGER NOT NULL DEFAULT 0 CHECK(subscribers_only IN (0, 1) AND (subscribers_only = 0 OR price = 0)),
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS posts_author ON posts(author_id, id DESC);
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
CREATE TABLE IF NOT EXISTS earnings (
    order_id TEXT NOT NULL REFERENCES orders(id),
    user_id INTEGER NOT NULL REFERENCES users(id),
    role TEXT NOT NULL CHECK(role IN ('author', 'referrer')),
    asset TEXT NOT NULL,
    amount TEXT NOT NULL,
    payout_address TEXT,
    payout_tx TEXT,
    PRIMARY KEY(order_id, role)
);
CREATE INDEX IF NOT EXISTS earnings_user ON earnings(user_id);
