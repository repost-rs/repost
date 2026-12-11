use axum::{
    Json,
    body::Bytes,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};

use crate::pricing::{self, PaymentAmount};
use crate::{App, Command, Error, Result, identity, now, payroof::Event, token, touch};

const QUOTE_LIFETIME: i64 = 3600;
const SUBSCRIPTION_PERIOD: i64 = 30 * 24 * 60 * 60;

#[derive(Deserialize)]
pub(crate) struct Checkout {
    kind: String,
    target: String,
    asset: String,
    expected_amount: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct CheckoutTarget {
    kind: String,
    target: String,
}

#[derive(Serialize)]
pub(crate) struct QuotedAsset {
    #[serde(flatten)]
    asset: crate::Asset,
    amount: String,
}

struct Offer {
    author: i64,
    post: Option<i64>,
    bps: u16,
    payout_address: Option<String>,
    link_owner: Option<i64>,
    chains: Vec<String>,
    amounts: Vec<PaymentAmount>,
}

fn offer(db: &Connection, kind: &str, target: &str) -> Result<Offer> {
    let sql = match kind {
        "post" => "SELECT u.id,p.id,u.commission_bps,u.payout_address,l.owner_id,u.payment_chains,p.payment_amounts
                   FROM links l JOIN posts p ON p.id=l.post_id JOIN users u ON u.id=p.author_id WHERE l.slug=?",
        "subscription" => "SELECT id,NULL,commission_bps,payout_address,NULL,payment_chains,subscription_amounts
                           FROM users WHERE handle=?",
        _ => return Err(Error::bad("Unknown checkout type.")),
    };
    let (mut result, chains, amounts) = db
        .query_row(sql, [target], |r| {
            Ok((
                Offer {
                    author: r.get(0)?,
                    post: r.get(1)?,
                    bps: r.get(2)?,
                    payout_address: r.get(3)?,
                    link_owner: r.get(4)?,
                    chains: Vec::new(),
                    amounts: Vec::new(),
                },
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
            ))
        })
        .optional()?
        .ok_or_else(Error::not_found)?;
    result.chains = pricing::decode_chains(&chains)?;
    result.amounts = pricing::decode_amounts(&amounts)?;
    Ok(result)
}

impl Offer {
    fn quote(&self, asset: &crate::Asset) -> Option<String> {
        pricing::quote(asset, &self.chains, &self.amounts)
    }
}

pub(crate) async fn options(
    State(app): State<App>,
    Query(req): Query<CheckoutTarget>,
) -> Result<Json<Vec<QuotedAsset>>> {
    let db = app.db.lock().map_err(|_| Error::internal())?;
    let request = offer(&db, &req.kind, &req.target)?;
    if app.payroof.is_none()
        || !request
            .payout_address
            .as_deref()
            .is_some_and(crate::valid_address)
    {
        return Ok(Json(Vec::new()));
    }
    Ok(Json(
        app.assets
            .iter()
            .filter_map(|asset| {
                request.quote(asset).map(|amount| QuotedAsset {
                    asset: asset.clone(),
                    amount,
                })
            })
            .collect(),
    ))
}

#[derive(Serialize)]
pub(crate) struct Order {
    id: String,
    chain: String,
    asset: String,
    amount: String,
    address: Option<String>,
    status: String,
    expires_at: i64,
}

pub(crate) async fn assets(State(app): State<App>) -> Json<Vec<crate::Asset>> {
    Json(if app.payroof.is_some() {
        app.assets.as_ref().clone()
    } else {
        vec![]
    })
}

fn read_order(db: &Connection, id: &str, buyer: i64) -> Result<Order> {
    db.query_row(
        "SELECT id,chain,asset,amount,address,status,expires_at FROM orders WHERE id=? AND buyer_id=?",
        params![id, buyer],
        |r| Ok(Order { id: r.get(0)?, chain: r.get(1)?, asset: r.get(2)?, amount: r.get(3)?,
            address: r.get(4)?, status: r.get(5)?, expires_at: r.get(6)? }),
    ).optional()?.ok_or_else(Error::not_found)
}

pub(crate) async fn order(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Order>> {
    let db = app.db.lock().map_err(|_| Error::internal())?;
    let buyer = identity(&db, &headers)?.require()?;
    Ok(Json(read_order(&db, &id, buyer)?))
}

pub(crate) async fn checkout(
    State(app): State<App>,
    headers: HeaderMap,
    Json(req): Json<Checkout>,
) -> Result<Json<Order>> {
    let roof = app
        .payroof
        .as_ref()
        .ok_or_else(|| Error::unavailable("Payments are not configured."))?;
    let asset = app
        .assets
        .iter()
        .find(|a| a.id == req.asset)
        .ok_or_else(|| Error::bad("Unsupported payment asset."))?;
    let (buyer, mut order) = {
        let mut db = app.db.lock().map_err(|_| Error::internal())?;
        let tx = db.transaction()?;
        let who = identity(&tx, &headers)?;
        let buyer = who.require()?;
        let offer = offer(&tx, &req.kind, &req.target)?;
        let (author, post, bps, link_owner) =
            (offer.author, offer.post, offer.bps, offer.link_owner);
        if buyer == author || offer.amounts.is_empty() {
            return Err(Error::bad("This content does not require this payment."));
        }
        let amount = offer.quote(asset).ok_or_else(|| {
            Error::bad("This author does not offer this purchase in that token or network.")
        })?;
        if req
            .expected_amount
            .as_ref()
            .is_some_and(|expected| expected != &amount)
        {
            return Err(Error::conflict(
                "This price changed. Close checkout and open it again for the current price.",
            ));
        }
        let author_address = offer
            .payout_address
            .filter(|a| crate::valid_address(a))
            .ok_or_else(|| Error::conflict("This author has not configured a payout address."))?;
        let stamp = now();
        let subscription: Option<i64> = tx
            .query_row(
                "SELECT expires_at FROM subscriptions WHERE user_id=? AND author_id=?",
                params![buyer, author],
                |r| r.get(0),
            )
            .optional()?;
        if subscription.is_some_and(|expiry| expiry > stamp) {
            return Err(Error::conflict("You already have an active subscription."));
        }
        if let Some(post) = post {
            let purchased: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM purchases WHERE user_id=? AND post_id=?)",
                params![buyer, post],
                |r| r.get(0),
            )?;
            if purchased {
                return Err(Error::conflict("This post is already unlocked."));
            }
            touch(&tx, &who, author, post, link_owner)?;
        }
        let existing: Option<String> = tx
            .query_row(
                "SELECT id FROM orders WHERE buyer_id=? AND author_id=? AND kind=? AND post_id IS ?
             AND asset=? AND amount=? AND status='pending' AND expires_at>? ORDER BY created_at DESC LIMIT 1",
                params![buyer, author, req.kind, post, asset.id, amount, stamp],
                |r| r.get(0),
            )
            .optional()?;
        let id = if let Some(id) = existing {
            id
        } else {
            let recent: i64 = tx.query_row(
                "SELECT COUNT(*) FROM orders WHERE buyer_id=? AND created_at>?",
                params![buyer, stamp - QUOTE_LIFETIME],
                |r| r.get(0),
            )?;
            if recent >= 20 {
                return Err(Error(
                    StatusCode::TOO_MANY_REQUESTS,
                    "Too many payment requests. Try again later.",
                ));
            }
            let (scope, target) = post.map_or(("author", author), |p| ("post", p));
            let referrer: Option<(i64, Option<String>)> =
                if post.is_none() && subscription.is_some() {
                    None
                } else {
                    let first: Option<i64> = tx.query_row(
                    "SELECT referrer_id FROM touches WHERE actor=? AND scope=? AND target=?",
                    params![format!("u:{buyer}"), scope, target], |r| r.get::<_, Option<i64>>(0),
                ).optional()?.flatten();
                    if let Some(referrer) = first.filter(|r| *r != buyer && *r != author) {
                        Some((
                            referrer,
                            tx.query_row(
                                "SELECT payout_address FROM users WHERE id=?",
                                [referrer],
                                |r| r.get(0),
                            )?,
                        ))
                    } else {
                        None
                    }
                };
            let (referrer_id, referrer_address) =
                referrer.map_or((None, None), |(id, address)| (Some(id), address));
            let id = token();
            tx.execute(
                "INSERT INTO orders(id,buyer_id,author_id,post_id,kind,chain,asset,amount,author_address,referrer_id,
                                    referrer_address,commission_bps,created_at,expires_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
                params![id,buyer,author,post,req.kind,asset.chain,asset.id,amount,author_address,
                    referrer_id,referrer_address,bps,stamp,stamp + QUOTE_LIFETIME],
            )?;
            id
        };
        let result = read_order(&tx, &id, buyer)?;
        tx.commit()?;
        (buyer, result)
    };
    if order.address.is_none() {
        let address = roof
            .address(&order.id, &order.chain)
            .await
            .map_err(|error| {
                tracing::warn!(%error, reference = %order.id, "Payroof destination unavailable");
                Error::unavailable("Payment address unavailable. Retry checkout in a moment.")
            })?;
        let db = app.db.lock().map_err(|_| Error::internal())?;
        db.execute(
            "UPDATE orders SET address=? WHERE id=? AND address IS NULL",
            params![address, order.id],
        )?;
        order = read_order(&db, &order.id, buyer)?;
    }
    Ok(Json(order))
}

pub(crate) async fn webhook(
    State(app): State<App>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode> {
    let roof = app.payroof.as_ref().ok_or_else(Error::not_found)?;
    let event = roof
        .verify(&headers, &body)
        .map_err(|_| Error(StatusCode::UNAUTHORIZED, "Invalid webhook."))?;
    if event.event != "confirmed" {
        return Ok(StatusCode::NO_CONTENT);
    }
    let mut db = app.db.lock().map_err(|_| Error::internal())?;
    let tx = db.transaction()?;
    apply_confirmation(&tx, &event, now())?;
    tx.commit()?;
    Ok(StatusCode::NO_CONTENT)
}

struct Confirmation {
    buyer: i64,
    author: i64,
    post: Option<i64>,
    chain: String,
    asset: String,
    due: String,
    address: Option<String>,
    author_address: String,
    referrer: Option<i64>,
    referrer_address: Option<String>,
    bps: u128,
    status: String,
}

fn apply_confirmation(tx: &Transaction<'_>, event: &Event, stamp: i64) -> Result<()> {
    let payment = tx.query_row(
        "SELECT buyer_id,author_id,post_id,chain,asset,amount,address,author_address,referrer_id,
                referrer_address,commission_bps,status FROM orders WHERE id=?",
        [&event.reference],
        |r| Ok(Confirmation { buyer: r.get(0)?, author: r.get(1)?, post: r.get(2)?,
            chain: r.get(3)?, asset: r.get(4)?, due: r.get(5)?, address: r.get(6)?, author_address: r.get(7)?,
            referrer: r.get(8)?, referrer_address: r.get(9)?, bps: u128::from(r.get::<_, u16>(10)?), status: r.get(11)? }),
    ).optional()?;
    let Some(payment) = payment else {
        return Ok(());
    };
    let Some(address) = payment.address else {
        return Err(Error::unavailable("Payment address is still provisioning."));
    };
    if tx.execute(
        "INSERT OR IGNORE INTO webhook_events VALUES(?,?)",
        params![event.id, stamp],
    )? == 0
    {
        return Ok(());
    }
    let due = payment.due.parse::<u128>().map_err(|_| Error::internal())?;
    let amount = event.amount.parse::<u128>().ok();
    let prior_subscription: Option<i64> = tx
        .query_row(
            "SELECT expires_at FROM subscriptions WHERE user_id=? AND author_id=?",
            params![payment.buyer, payment.author],
            |r| r.get(0),
        )
        .optional()?;
    let duplicate = if let Some(post) = payment.post {
        tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM purchases WHERE user_id=? AND post_id=?)",
            params![payment.buyer, post],
            |r| r.get(0),
        )?
    } else {
        prior_subscription.is_some_and(|expiry| expiry > stamp)
    };
    let qualified = payment.status == "pending"
        && !duplicate
        && payment.chain == event.chain
        && payment.asset == event.asset
        && address.eq_ignore_ascii_case(&event.address)
        && amount.is_some_and(|paid| paid >= due);
    let disposition = if qualified { "applied" } else { "review" };
    if tx.execute(
        "INSERT OR IGNORE INTO confirmed_transfers VALUES(?,?,?,?,?,?,?,?)",
        params![
            event.transfer,
            event.reference,
            event.chain,
            event.asset,
            event.address,
            event.amount,
            disposition,
            stamp
        ],
    )? == 0
    {
        return Ok(());
    }
    if !qualified {
        tracing::warn!(reference = %event.reference, transfer = %event.transfer, "payment needs operator review");
        return Ok(());
    }
    let amount = amount.ok_or_else(Error::internal)?;
    let referrer = payment
        .referrer
        .filter(|_| payment.post.is_some() || prior_subscription.is_none());
    let commission = if referrer.is_some() {
        // Calculate floor(amount * bps / 10_000) without overflowing.
        (amount / 10_000) * payment.bps + ((amount % 10_000) * payment.bps) / 10_000
    } else {
        0
    };
    if let Some(post) = payment.post {
        tx.execute(
            "INSERT INTO purchases VALUES(?,?)",
            params![payment.buyer, post],
        )?;
    } else {
        tx.execute(
            "INSERT INTO subscriptions(user_id,author_id,expires_at) VALUES(?,?,?)
             ON CONFLICT(user_id,author_id) DO UPDATE SET expires_at=excluded.expires_at",
            params![payment.buyer, payment.author, stamp + SUBSCRIPTION_PERIOD],
        )?;
    }
    tx.execute(
        "UPDATE orders SET status='confirmed',confirmed_at=? WHERE id=?",
        params![stamp, event.reference],
    )?;
    tx.execute(
        "INSERT INTO earnings(order_id,user_id,role,asset,amount,payout_address) VALUES(?,?,'author',?,?,?)",
        params![event.reference,payment.author,payment.asset,(amount-commission).to_string(),payment.author_address],
    )?;
    if let Some(referrer) = referrer.filter(|_| commission > 0) {
        tx.execute(
            "INSERT INTO earnings(order_id,user_id,role,asset,amount,payout_address)
             VALUES(?,?,'referrer',?,?,COALESCE(?, (SELECT payout_address FROM users WHERE id=?)))",
            params![
                event.reference,
                referrer,
                payment.asset,
                commission.to_string(),
                payment.referrer_address,
                referrer
            ],
        )?;
    }
    Ok(())
}

pub(crate) fn settlement(db: &Connection, command: Command) -> anyhow::Result<()> {
    use serde_json::json;
    match command {
        Command::Healthcheck => unreachable!("handled before opening the database"),
        Command::Payouts => {
            let mut query = db.prepare(
                "SELECT id,order_id,chain,asset,address,amount,received_at FROM confirmed_transfers
                 WHERE disposition='review' ORDER BY received_at",
            )?;
            let review = query.query_map([], |r| Ok(json!({
                "transfer":r.get::<_,String>(0)?, "order_id":r.get::<_,String>(1)?, "chain":r.get::<_,String>(2)?,
                "asset":r.get::<_,String>(3)?, "address":r.get::<_,String>(4)?, "amount":r.get::<_,String>(5)?,
                "received_at":r.get::<_,i64>(6)?,
            })))?.collect::<rusqlite::Result<Vec<_>>>()?;
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "withdrawals": crate::withdrawals::queue(db)?, "review":review
                }))?
            );
        }
        Command::RecordWithdrawal { id, transaction } => {
            crate::withdrawals::settle(db, &id, &transaction)?
        }
        Command::CancelWithdrawal {
            id,
            confirm_not_broadcast,
        } => {
            anyhow::ensure!(
                confirm_not_broadcast,
                "Confirm the transfer was never broadcast"
            );
            crate::withdrawals::cancel(db, &id)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ASSET: &str = "eip155:8453/slip44:60";
    const ADDRESS: &str = "0x1111111111111111111111111111111111111111";

    fn fixture() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        crate::initialize(&db).unwrap();
        db.execute_batch(
            "INSERT INTO users(id,handle,password_hash) VALUES (1,'buyer','x'),(2,'writer','x'),(3,'friend','x');
             INSERT INTO posts(id,author_id,body,created_at) VALUES (10,2,'locked',1);",
        ).unwrap();
        db
    }

    fn invoice(db: &Connection, order: &str, post: Option<i64>) {
        let kind = if post.is_some() {
            "post"
        } else {
            "subscription"
        };
        db.execute(
            "INSERT INTO orders(id,buyer_id,author_id,post_id,kind,chain,asset,amount,address,author_address,
              referrer_id,referrer_address,commission_bps,created_at,expires_at)
              VALUES(?,1,2,?,?,'eip155:8453',?,'2000',?,?,3,?,1250,1,2)",
            params![order,post,kind,ASSET,ADDRESS,ADDRESS,ADDRESS],
        ).unwrap();
    }

    fn event(order: &str, id: &str, transfer: &str, amount: &str) -> Event {
        Event {
            id: id.into(),
            event: "confirmed".into(),
            transfer: transfer.into(),
            project: "repost".into(),
            reference: order.into(),
            chain: "eip155:8453".into(),
            asset: ASSET.into(),
            address: ADDRESS.into(),
            amount: amount.into(),
        }
    }

    fn confirm(db: &mut Connection, event: &Event, stamp: i64) {
        let tx = db.transaction().unwrap();
        assert!(apply_confirmation(&tx, event, stamp).is_ok());
        tx.commit().unwrap();
    }

    fn earnings(db: &Connection, order: &str) -> Vec<(String, String)> {
        db.prepare("SELECT role,amount FROM earnings WHERE order_id=? ORDER BY role")
            .unwrap()
            .query_map([order], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    #[test]
    fn only_matching_funded_transfer_unlocks_and_duplicates_do_not_credit_again() {
        let mut db = fixture();
        invoice(&db, "post-a", Some(10));
        let mut wrong_chain = event("post-a", "e1", "t1", "2400");
        wrong_chain.chain = "eip155:1".into();
        confirm(&mut db, &wrong_chain, 100);
        confirm(&mut db, &event("post-a", "e2", "t2", "1999"), 100);
        assert!(earnings(&db, "post-a").is_empty());
        assert_eq!(
            db.query_row("SELECT COUNT(*) FROM purchases", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
        let paid = event("post-a", "e3", "t3", "2400");
        confirm(&mut db, &paid, 101);
        confirm(&mut db, &paid, 102);
        confirm(&mut db, &event("post-a", "e4", "t3", "2400"), 103);
        invoice(&db, "post-b", Some(10));
        confirm(&mut db, &event("post-b", "e5", "t5", "2000"), 104);
        assert_eq!(
            earnings(&db, "post-a"),
            vec![
                ("author".into(), "2100".into()),
                ("referrer".into(), "300".into())
            ]
        );
        assert!(earnings(&db, "post-b").is_empty());
        assert_eq!(
            db.query_row("SELECT COUNT(*) FROM purchases", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            db.query_row(
                "SELECT COUNT(*) FROM confirmed_transfers WHERE disposition='review'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            3
        );
    }

    #[test]
    fn commissions_only_apply_to_the_first_subscription() {
        let mut db = fixture();
        invoice(&db, "new", None);
        confirm(&mut db, &event("new", "e1", "t1", "2000"), 100);
        assert_eq!(earnings(&db, "new").len(), 2);
        invoice(&db, "renewal", None);
        confirm(
            &mut db,
            &event("renewal", "e2", "t2", "2000"),
            100 + SUBSCRIPTION_PERIOD,
        );
        assert_eq!(
            earnings(&db, "renewal"),
            vec![("author".into(), "2000".into())]
        );
    }
}
