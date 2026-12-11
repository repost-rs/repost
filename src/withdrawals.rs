use std::collections::{BTreeMap, HashSet};

use anyhow::{Context, ensure};
use axum::{Json, extract::State, http::HeaderMap};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Value, json};

use crate::{App, Asset, Error, Result, identity, now, pricing, token, valid_address};

const BPS: u128 = 10_000;

#[derive(Clone, Debug, Serialize)]
pub(crate) struct Policy {
    pub(crate) asset: String,
    #[serde(serialize_with = "serialize_units")]
    minimum: u128,
    service_fee_bps: u16,
    #[serde(serialize_with = "serialize_units")]
    network_fee: u128,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PolicyInput {
    asset: String,
    minimum: String,
    service_fee_bps: u16,
    network_fee: String,
}

fn serialize_units<S: Serializer>(
    amount: &u128,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    serializer.serialize_str(&amount.to_string())
}

fn units(raw: &str) -> Option<u128> {
    if !raw.bytes().all(|byte| byte.is_ascii_digit()) || (raw.starts_with('0') && raw != "0") {
        return None;
    }
    raw.parse().ok()
}

pub(crate) fn policies(raw: &str, catalog: &[Asset]) -> anyhow::Result<Vec<Policy>> {
    let input: Vec<PolicyInput> =
        serde_json::from_str(raw).context("invalid withdrawal policies JSON")?;
    let mut seen = HashSet::new();
    let mut policies = Vec::with_capacity(input.len());
    for input in input {
        let asset = input.asset;
        ensure!(
            catalog.iter().any(|entry| entry.id == asset),
            "unknown withdrawal asset {asset}"
        );
        ensure!(
            seen.insert(asset.clone()),
            "duplicate withdrawal asset {asset}"
        );
        let minimum = units(&input.minimum)
            .filter(|minimum| *minimum > 0)
            .with_context(|| format!("invalid withdrawal minimum for {asset}"))?;
        let network_fee = units(&input.network_fee)
            .with_context(|| format!("invalid network fee for {asset}"))?;
        ensure!(
            u128::from(input.service_fee_bps) < BPS,
            "withdrawal service fee must be less than 10000 bps for {asset}"
        );
        let policy = Policy {
            asset,
            minimum,
            service_fee_bps: input.service_fee_bps,
            network_fee,
        };
        ensure!(
            policy.fees(minimum).1 > 0,
            "withdrawal minimum must leave a positive net payout for {}",
            policy.asset
        );
        policies.push(policy);
    }
    Ok(policies)
}

impl Policy {
    fn fees(&self, gross: u128) -> (u128, u128) {
        // Split the multiplication so the intermediate fits even at u128::MAX.
        let bps = u128::from(self.service_fee_bps);
        let service = (gross / BPS) * bps + ((gross % BPS) * bps).div_ceil(BPS);
        let net = gross
            .saturating_sub(service)
            .saturating_sub(self.network_fee);
        (service, net)
    }

    fn minimum_for(&self, personal: &[pricing::PaymentAmount]) -> u128 {
        personal
            .iter()
            .filter(|entry| entry.asset == self.asset)
            .filter_map(|entry| units(&entry.amount))
            .fold(self.minimum, u128::max)
    }
}

#[derive(Serialize)]
pub struct Balance {
    asset: String,
    payout_address: Option<String>,
    available: String,
    minimum: Option<String>,
    service_fee_bps: Option<u16>,
    service_fee: Option<String>,
    network_fee: Option<String>,
    net: Option<String>,
    eligible: bool,
}

impl Balance {
    fn new(
        asset: String,
        payout_address: Option<String>,
        available: u128,
        policy: Option<&Policy>,
        personal: &[pricing::PaymentAmount],
    ) -> Self {
        let mut balance = Self {
            asset,
            payout_address,
            available: available.to_string(),
            minimum: None,
            service_fee_bps: None,
            service_fee: None,
            network_fee: None,
            net: None,
            eligible: false,
        };
        if let Some(policy) = policy {
            let minimum = policy.minimum_for(personal);
            let (service, net) = policy.fees(available);
            balance.minimum = Some(minimum.to_string());
            balance.service_fee_bps = Some(policy.service_fee_bps);
            balance.service_fee = Some(service.to_string());
            balance.network_fee = Some(policy.network_fee.to_string());
            balance.net = Some(net.to_string());
            balance.eligible = available >= minimum
                && net > 0
                && balance.payout_address.as_deref().is_some_and(valid_address);
        }
        balance
    }
}

#[derive(Serialize)]
pub struct Withdrawal {
    id: String,
    asset: String,
    payout_address: String,
    gross: String,
    service_fee: String,
    network_fee: String,
    net: String,
    created_at: i64,
    status: String,
    tx_hash: Option<String>,
}

impl Withdrawal {
    const COLUMNS: &str =
        "id,asset,payout_address,gross,service_fee,network_fee,net,created_at,status,tx_hash";

    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            asset: row.get(1)?,
            payout_address: row.get(2)?,
            gross: row.get(3)?,
            service_fee: row.get(4)?,
            network_fee: row.get(5)?,
            net: row.get(6)?,
            created_at: row.get(7)?,
            status: row.get(8)?,
            tx_hash: row.get(9)?,
        })
    }
}

#[derive(Serialize)]
pub struct WithdrawalList {
    balances: Vec<Balance>,
    requests: Vec<Withdrawal>,
}

fn personal_minimums(db: &Connection, user: i64) -> Result<Vec<pricing::PaymentAmount>> {
    let raw: String = db.query_row(
        "SELECT withdrawal_minimums FROM users WHERE id=?",
        [user],
        |r| r.get(0),
    )?;
    pricing::decode_amounts(&raw)
}

fn sum_units(sum: u128, amount: &str) -> Result<u128> {
    units(amount)
        .and_then(|amount| sum.checked_add(amount))
        .ok_or_else(|| {
            tracing::error!("invalid or overflowing earnings balance");
            Error::internal()
        })
}

pub async fn list(State(app): State<App>, headers: HeaderMap) -> Result<Json<WithdrawalList>> {
    let db = app.db.lock().map_err(|_| Error::internal())?;
    let tx = db.unchecked_transaction()?;
    let user = identity(&tx, &headers)?.require()?;
    let personal = personal_minimums(&tx, user)?;
    let mut grouped = BTreeMap::new();
    {
        let mut stmt = tx.prepare(
            "SELECT asset,payout_address,amount FROM earnings
             WHERE user_id=? AND withdrawal_id IS NULL AND payout_tx IS NULL",
        )?;
        let mut rows = stmt.query([user])?;
        while let Some(row) = rows.next()? {
            let asset: String = row.get(0)?;
            let address: Option<String> = row.get(1)?;
            let amount: String = row.get(2)?;
            let sum = grouped.entry((asset, address)).or_insert(0);
            *sum = sum_units(*sum, &amount)?;
        }
    }
    let balances = grouped
        .into_iter()
        .map(|((asset, address), amount)| {
            let policy = app.withdrawal_policies.iter().find(|p| p.asset == asset);
            Balance::new(asset, address, amount, policy, &personal)
        })
        .collect();
    let requests = tx
        .prepare(&format!(
            "SELECT {} FROM withdrawals WHERE user_id=? ORDER BY created_at DESC, rowid DESC",
            Withdrawal::COLUMNS
        ))?
        .query_map([user], Withdrawal::from_row)?
        .collect::<rusqlite::Result<_>>()?;
    tx.commit()?;
    Ok(Json(WithdrawalList { balances, requests }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    asset: String,
    payout_address: String,
    expected_gross: Option<String>,
    expected_net: Option<String>,
}

pub async fn request(
    State(app): State<App>,
    headers: HeaderMap,
    Json(input): Json<Request>,
) -> Result<Json<Withdrawal>> {
    let db = app.db.lock().map_err(|_| Error::internal())?;
    let tx = immediate(&db)?;
    let user = identity(&tx, &headers)?.require()?;
    let policy = app
        .withdrawal_policies
        .iter()
        .find(|p| p.asset == input.asset)
        .ok_or_else(|| Error::bad("Withdrawals are not enabled for this token."))?;
    let result = reserve(&tx, user, policy, input)?;
    tx.commit()?;
    Ok(Json(result))
}

fn immediate(db: &Connection) -> rusqlite::Result<Transaction<'_>> {
    // An independent CLI process can write too; lock before reading available earnings.
    Transaction::new_unchecked(db, TransactionBehavior::Immediate)
}

const AVAILABLE_GROUP: &str =
    "user_id=? AND asset=? AND payout_address=? AND withdrawal_id IS NULL AND payout_tx IS NULL";

fn reserve(tx: &Transaction<'_>, user: i64, policy: &Policy, input: Request) -> Result<Withdrawal> {
    if !valid_address(&input.payout_address) {
        return Err(Error::bad("Choose a valid earnings payout address."));
    }
    let personal = personal_minimums(tx, user)?;
    let (gross, count) = {
        let mut stmt = tx.prepare(&format!(
            "SELECT amount FROM earnings WHERE {AVAILABLE_GROUP}"
        ))?;
        let mut rows = stmt.query(params![user, input.asset, input.payout_address])?;
        let (mut gross, mut count) = (0, 0);
        while let Some(row) = rows.next()? {
            gross = sum_units(gross, &row.get::<_, String>(0)?)?;
            count += 1;
        }
        (gross, count)
    };
    let (service_fee, net) = policy.fees(gross);
    let gross_text = gross.to_string();
    let net_text = net.to_string();
    if input
        .expected_gross
        .is_some_and(|expected| expected != gross_text)
        || input
            .expected_net
            .is_some_and(|expected| expected != net_text)
    {
        return Err(Error::conflict(
            "This balance changed. Refresh your withdrawal quote.",
        ));
    }
    if gross < policy.minimum_for(&personal) || net == 0 {
        return Err(Error::conflict(
            "This balance is below the withdrawal minimum.",
        ));
    }
    let withdrawal = Withdrawal {
        id: token(),
        asset: input.asset,
        payout_address: input.payout_address,
        gross: gross_text,
        service_fee: service_fee.to_string(),
        network_fee: policy.network_fee.to_string(),
        net: net_text,
        created_at: now(),
        status: "pending".into(),
        tx_hash: None,
    };
    tx.execute(
        "INSERT INTO withdrawals(id,user_id,asset,payout_address,gross,service_fee,network_fee,net,created_at)
         VALUES(?,?,?,?,?,?,?,?,?)",
        params![
            withdrawal.id, user, withdrawal.asset, withdrawal.payout_address, withdrawal.gross,
            withdrawal.service_fee, withdrawal.network_fee, withdrawal.net, withdrawal.created_at,
        ],
    )?;
    let updated = tx.execute(
        &format!("UPDATE earnings SET withdrawal_id=? WHERE {AVAILABLE_GROUP}"),
        params![
            withdrawal.id,
            user,
            withdrawal.asset,
            withdrawal.payout_address
        ],
    )?;
    if updated == 0 || updated != count {
        return Err(Error::internal());
    }
    Ok(withdrawal)
}

fn chain(asset: &str) -> anyhow::Result<&str> {
    asset
        .split_once('/')
        .map(|(chain, _)| chain)
        .filter(|chain| !chain.is_empty())
        .context("withdrawal asset has no chain")
}

pub(crate) fn queue(db: &Connection) -> anyhow::Result<Vec<Value>> {
    let mut stmt = db.prepare(&format!(
        "SELECT {},user_id FROM withdrawals WHERE status='pending' ORDER BY created_at,rowid",
        Withdrawal::COLUMNS
    ))?;
    let rows = stmt.query_map([], |r| Ok((Withdrawal::from_row(r)?, r.get::<_, i64>(10)?)))?;
    let mut queue = Vec::new();
    for row in rows {
        let (withdrawal, user) = row?;
        let mut entry = serde_json::to_value(&withdrawal)?;
        entry["chain"] = json!(chain(&withdrawal.asset)?);
        entry["user_id"] = json!(user);
        queue.push(entry);
    }
    Ok(queue)
}

fn find(db: &Connection, id: &str) -> anyhow::Result<(Withdrawal, i64)> {
    db.query_row(
        &format!(
            "SELECT {},user_id FROM withdrawals WHERE id=?",
            Withdrawal::COLUMNS
        ),
        [id],
        |r| Ok((Withdrawal::from_row(r)?, r.get(10)?)),
    )
    .optional()?
    .context("withdrawal not found")
}

fn verify_reservation(
    db: &Connection,
    withdrawal: &Withdrawal,
    user: i64,
) -> anyhow::Result<usize> {
    let mut stmt = db.prepare(
        "SELECT amount,user_id,asset,payout_address,payout_tx FROM earnings WHERE withdrawal_id=?",
    )?;
    let mut rows = stmt.query([&withdrawal.id])?;
    let (mut total, mut count) = (0_u128, 0);
    while let Some(row) = rows.next()? {
        ensure!(
            row.get::<_, i64>(1)? == user
                && row.get::<_, String>(2)? == withdrawal.asset
                && row.get::<_, Option<String>>(3)?.as_ref() == Some(&withdrawal.payout_address)
                && row.get::<_, Option<String>>(4)?.is_none(),
            "withdrawal includes an unexpected or already paid earning"
        );
        total = units(&row.get::<_, String>(0)?)
            .and_then(|amount| total.checked_add(amount))
            .context("invalid or overflowing reserved amount")?;
        count += 1;
    }
    ensure!(
        count > 0 && total.to_string() == withdrawal.gross,
        "withdrawal does not match its reserved earnings"
    );
    Ok(count)
}

pub(crate) fn settle(db: &Connection, id: &str, hash: &str) -> anyhow::Result<()> {
    let hash = hash.to_ascii_lowercase();
    ensure!(
        hash.len() == 66
            && hash.starts_with("0x")
            && hash[2..].bytes().all(|b| b.is_ascii_hexdigit()),
        "expected a 32-byte EVM transaction hash"
    );
    let tx = immediate(db)?;
    let (withdrawal, user) = find(&tx, id)?;
    if withdrawal.status == "paid" && withdrawal.tx_hash.as_deref() == Some(&hash) {
        return Ok(());
    }
    ensure!(withdrawal.status == "pending", "withdrawal is not pending");
    let chain = chain(&withdrawal.asset)?;
    let hash_used: bool = tx.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM withdrawals
            WHERE lower(tx_hash)=?1 AND substr(asset,1,instr(asset,'/')-1)=?2
            UNION ALL
            SELECT 1 FROM earnings
            WHERE lower(payout_tx)=?1 AND substr(asset,1,instr(asset,'/')-1)=?2
        )",
        params![hash, chain],
        |r| r.get(0),
    )?;
    ensure!(
        !hash_used,
        "transaction hash is already recorded on this chain"
    );
    let count = verify_reservation(&tx, &withdrawal, user)?;
    ensure!(
        tx.execute(
            "UPDATE earnings SET payout_tx=? WHERE withdrawal_id=?",
            params![hash, id]
        )? == count,
        "could not mark all reserved earnings paid"
    );
    ensure!(
        tx.execute(
            "UPDATE withdrawals SET status='paid',tx_hash=?,settled_at=? WHERE id=? AND status='pending'",
            params![hash, now(), id],
        )? == 1,
        "withdrawal is not pending"
    );
    tx.commit()?;
    Ok(())
}

/// Operators must only cancel a request if its payout was never broadcast.
pub(crate) fn cancel(db: &Connection, id: &str) -> anyhow::Result<()> {
    let tx = immediate(db)?;
    let (withdrawal, user) = find(&tx, id)?;
    ensure!(withdrawal.status == "pending", "withdrawal is not pending");
    let count = verify_reservation(&tx, &withdrawal, user)?;
    ensure!(
        tx.execute(
            "UPDATE earnings SET withdrawal_id=NULL WHERE withdrawal_id=?",
            [id]
        )? == count,
        "could not release all reserved earnings"
    );
    ensure!(
        tx.execute(
            "UPDATE withdrawals SET status='cancelled' WHERE id=? AND status='pending'",
            [id]
        )? == 1,
        "withdrawal is not pending"
    );
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ETH: &str = "eip155:8453/slip44:60";
    const TOKEN: &str = "eip155:8453/erc20:0x3333333333333333333333333333333333333333";
    const MAINNET_ETH: &str = "eip155:1/slip44:60";
    const OLD: &str = "0x1111111111111111111111111111111111111111";
    const NEW: &str = "0x2222222222222222222222222222222222222222";

    fn fixture() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        crate::initialize(&db).unwrap();
        db.execute(
            "INSERT INTO users(id,handle,password_hash,payout_address)
             VALUES (1,'buyer','x',NULL),(2,'writer','x',?)",
            [NEW],
        )
        .unwrap();
        db
    }

    fn earning(db: &Connection, id: &str, asset: &str, amount: &str, address: &str) {
        db.execute(
            "INSERT INTO orders(id,buyer_id,author_id,kind,chain,asset,amount,author_address,
                 commission_bps,created_at,expires_at)
             VALUES (?,1,2,'subscription',?,?,?,?,0,1,2)",
            params![id, chain(asset).unwrap(), asset, amount, address],
        )
        .unwrap();
        db.execute(
            "INSERT INTO earnings(order_id,user_id,role,asset,amount,payout_address)
             VALUES (?,2,'author',?,?,?)",
            params![id, asset, amount, address],
        )
        .unwrap();
    }

    fn policy(asset: &str) -> Policy {
        Policy {
            asset: asset.into(),
            minimum: 20,
            service_fee_bps: 125,
            network_fee: 3,
        }
    }

    fn submit(
        db: &Connection,
        asset: &str,
        address: &str,
        quote: Option<(&str, &str)>,
    ) -> Result<Withdrawal> {
        let tx = immediate(db)?;
        let result = reserve(
            &tx,
            2,
            &policy(asset),
            Request {
                asset: asset.into(),
                payout_address: address.into(),
                expected_gross: quote.map(|(gross, _)| gross.into()),
                expected_net: quote.map(|(_, net)| net.into()),
            },
        )?;
        tx.commit()?;
        Ok(result)
    }

    #[test]
    fn policy_validates_catalog_bps_and_positive_net_at_floor() {
        let assets = crate::payroof::assets(
            &json!([{"id": TOKEN,"label": "Example","decimals": 6}]).to_string(),
        )
        .unwrap();
        let mut rule =
            json!({"asset": TOKEN, "minimum": "20", "service_fee_bps": 125, "network_fee": "3"});
        let decode = |raw: Value| policies(&raw.to_string(), &assets);
        let config = decode(json!([rule])).unwrap();
        assert_eq!(serde_json::to_value(&config).unwrap(), json!([rule]));
        assert!(decode(json!([])).unwrap().is_empty());
        assert!(decode(json!([rule, rule])).is_err());
        for (key, value) in [
            ("asset", json!(ETH)),
            ("minimum", json!("0")),
            ("minimum", json!("01")),
            ("minimum", json!(20)),
            ("service_fee_bps", json!(10_000)),
            ("service_fee_bps", json!(-1)),
            ("network_fee", json!("19")),
            (
                "network_fee",
                json!("340282366920938463463374607431768211456"),
            ),
        ] {
            let mut invalid = rule.clone();
            invalid[key] = value;
            assert!(decode(json!([invalid])).is_err(), "{key}: {invalid}");
        }
        rule["network_fee"] = json!("0");
        assert!(decode(json!([rule])).is_ok());
    }

    #[test]
    fn fees_round_up_without_overflow_and_personal_threshold_can_only_raise_floor() {
        let p = policy(ETH);
        assert_eq!(p.fees(0), (0, 0));
        assert_eq!(p.fees(1), (1, 0));
        assert_eq!(p.fees(81), (2, 76));
        let (service, net) = p.fees(u128::MAX);
        assert_eq!(service, u128::MAX.div_ceil(80));
        assert_eq!(net + service + p.network_fee, u128::MAX);
        let disabled = Balance::new(TOKEN.into(), Some(OLD.into()), 100, None, &[]);
        assert!(!disabled.eligible);
        assert!(disabled.minimum.is_none() && disabled.net.is_none());
        let mut personal = vec![pricing::PaymentAmount {
            asset: ETH.into(),
            amount: "19".into(),
        }];
        assert_eq!(p.minimum_for(&personal), 20);
        personal[0].amount = "100".into();
        assert_eq!(p.minimum_for(&personal), 100);
        let balance = Balance::new(ETH.into(), Some(OLD.into()), 99, Some(&p), &personal);
        assert!(!balance.eligible);
        assert_eq!(balance.minimum.as_deref(), Some("100"));
    }

    #[test]
    fn reserves_exact_snapshot_once_and_rolls_back_insert_when_reservation_fails() {
        let db = fixture();
        earning(&db, "first", ETH, "81", OLD);
        earning(&db, "second", ETH, "19", OLD);
        earning(&db, "new-address", ETH, "200", NEW);
        earning(&db, "other-token", TOKEN, "150", OLD);
        db.execute(
            "UPDATE users SET withdrawal_minimums=? WHERE id=2",
            [json!([{"asset": ETH, "amount": "100"}]).to_string()],
        )
        .unwrap();
        assert!(submit(&db, ETH, OLD, Some(("100", "96"))).is_err());
        assert!(queue(&db).unwrap().is_empty());
        db.execute_batch(
            "CREATE TRIGGER reject_reservation BEFORE UPDATE OF withdrawal_id ON earnings
             WHEN NEW.order_id='second' BEGIN SELECT RAISE(ABORT,'test reservation failure'); END;",
        )
        .unwrap();
        assert!(submit(&db, ETH, OLD, Some(("100", "95"))).is_err());
        let counts: (i64, i64) = db
            .query_row(
                "SELECT (SELECT count(*) FROM withdrawals),
                        (SELECT count(*) FROM earnings WHERE withdrawal_id IS NOT NULL)",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(counts, (0, 0));
        db.execute_batch("DROP TRIGGER reject_reservation").unwrap();
        let first = submit(&db, ETH, OLD, Some(("100", "95"))).unwrap();
        assert_eq!(first.payout_address, OLD);
        let rows = queue(&db).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["id"], first.id);
        assert_eq!(rows[0]["chain"], "eip155:8453");
        assert!(submit(&db, ETH, OLD, None).is_err());
        assert_eq!(submit(&db, ETH, NEW, None).unwrap().gross, "200");
        assert_eq!(submit(&db, TOKEN, OLD, None).unwrap().gross, "150");
    }

    #[test]
    fn refuses_an_overflowing_group_without_reserving_it() {
        let db = fixture();
        earning(&db, "maximum", ETH, &u128::MAX.to_string(), OLD);
        earning(&db, "one-more", ETH, "1", OLD);
        assert!(submit(&db, ETH, OLD, None).is_err());
        assert!(queue(&db).unwrap().is_empty());
    }

    #[test]
    fn settlement_and_cancellation_preserve_accounting_and_block_hash_reuse_by_chain() {
        let db = fixture();
        earning(&db, "first", ETH, "100", OLD);
        earning(&db, "legacy", TOKEN, "200", NEW);
        earning(&db, "second", TOKEN, "210", OLD);
        earning(&db, "other-chain", MAINNET_ETH, "250", OLD);
        let hash = format!("0x{}", "aB".repeat(32));
        let legacy_hash = format!("0x{}", "cD".repeat(32));
        db.execute(
            "UPDATE earnings SET payout_tx=? WHERE order_id='legacy'",
            [&legacy_hash],
        )
        .unwrap();
        let first = submit(&db, ETH, OLD, None).unwrap();
        assert!(settle(&db, &first.id, "invalid").is_err());
        assert!(settle(&db, &first.id, &legacy_hash.to_ascii_lowercase()).is_err());
        assert_eq!(queue(&db).unwrap().len(), 1);
        db.execute_batch(
            "CREATE TRIGGER reject_settlement BEFORE UPDATE OF status ON withdrawals
             BEGIN SELECT RAISE(ABORT,'test settlement failure'); END;",
        )
        .unwrap();
        assert!(settle(&db, &first.id, &hash).is_err());
        assert_eq!(queue(&db).unwrap().len(), 1);
        db.execute_batch("DROP TRIGGER reject_settlement").unwrap();
        settle(&db, &first.id, &hash).unwrap();
        settle(&db, &first.id, &hash.to_ascii_lowercase()).unwrap();
        assert!(settle(&db, &first.id, &format!("0x{}", "11".repeat(32))).is_err());
        assert!(cancel(&db, &first.id).is_err());
        assert!(queue(&db).unwrap().is_empty());
        assert!(submit(&db, ETH, OLD, None).is_err());
        let (payout_hash, paid): (String, Option<i64>) = db
            .query_row(
                "SELECT e.payout_tx,w.settled_at FROM earnings e JOIN withdrawals w
                 ON w.id=e.withdrawal_id WHERE e.order_id='first' AND w.status='paid'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(payout_hash, hash.to_ascii_lowercase());
        assert!(paid.is_some());

        let second = submit(&db, TOKEN, OLD, None).unwrap();
        assert!(settle(&db, &second.id, &hash).is_err());
        let other_chain = submit(&db, MAINNET_ETH, OLD, None).unwrap();
        settle(&db, &other_chain.id, &hash).unwrap();
        cancel(&db, &second.id).unwrap();
        assert!(settle(&db, &second.id, &hash).is_err());
        assert!(cancel(&db, &second.id).is_err());
        assert_eq!(find(&db, &second.id).unwrap().0.status, "cancelled");
        let replacement = submit(&db, TOKEN, OLD, None).unwrap();
        assert_ne!(replacement.id, second.id);
        assert_eq!(replacement.gross, second.gross);
    }
}
