use std::{
    collections::HashSet,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, anyhow, ensure};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header::AUTHORIZATION};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use url::{Host, Url};

const MAX_BODY: usize = 64 * 1024;
const WEBHOOK_WINDOW: u64 = 300;
const MAX_DECIMALS: u8 = 36;

#[derive(Clone)]
pub struct Payroof {
    client: reqwest::Client,
    base: Url,
    project: String,
    authorization: HeaderValue,
    key: [u8; 32],
}

#[derive(Debug, Deserialize)]
pub struct Event {
    pub id: String,
    pub event: String,
    pub transfer: String,
    pub project: String,
    pub reference: String,
    pub chain: String,
    pub asset: String,
    pub address: String,
    pub amount: String,
}

#[derive(Deserialize)]
struct Allocation {
    project: String,
    reference: String,
    destinations: Vec<Destination>,
}

#[derive(Deserialize)]
struct Destination {
    chain: String,
    address: String,
}

impl Payroof {
    pub fn new(base: &str, project: String, token: String, secret: &str) -> Result<Self> {
        ensure!(valid_project(&project), "invalid Payroof project name");
        credential(&token, "prf_").context("invalid Payroof bearer token")?;
        let mut authorization =
            HeaderValue::from_str(&format!("Bearer {token}")).context("invalid Payroof token")?;
        authorization.set_sensitive(true);
        let key = credential(secret, "whsec_").context("invalid Payroof webhook secret")?;

        ensure!(base.trim() == base, "invalid Payroof API origin");
        let base = Url::parse(base).map_err(|_| anyhow!("invalid Payroof API origin"))?;
        let loopback = match base.host() {
            Some(Host::Domain("localhost")) => true,
            Some(Host::Ipv4(ip)) => ip.is_loopback(),
            Some(Host::Ipv6(ip)) => ip.is_loopback(),
            _ => false,
        };
        ensure!(
            base.host().is_some()
                && base.username().is_empty()
                && base.password().is_none()
                && base.query().is_none()
                && base.fragment().is_none()
                && base.path() == "/"
                && (base.scheme() == "https" || (base.scheme() == "http" && loopback)),
            "Payroof base must be an HTTPS origin (HTTP allowed on loopback only)"
        );
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .build()
            .context("could not initialize Payroof HTTP client")?;
        Ok(Self {
            client,
            base,
            project,
            authorization,
            key,
        })
    }

    pub async fn address(&self, reference: &str, chain: &str) -> Result<String> {
        ensure!(supported_chain(chain), "unsupported Payroof chain");
        // URL path builders normalize standalone dot segments rather than sending them.
        ensure!(
            valid_reference(reference) && !matches!(reference, "." | ".."),
            "invalid Payroof reference"
        );
        let mut url = self.base.clone();
        url.path_segments_mut()
            .map_err(|_| anyhow!("invalid Payroof API origin"))?
            .extend(["v1", "projects", &self.project, "references", reference]);
        let mut response = self
            .client
            .put(url)
            .header(AUTHORIZATION, self.authorization.clone())
            .send()
            .await
            .map_err(reqwest::Error::without_url)
            .context("Payroof address allocation request failed")?;
        ensure!(
            matches!(response.status(), StatusCode::OK | StatusCode::CREATED),
            "Payroof address allocation returned HTTP {}",
            response.status()
        );
        ensure!(
            response.content_length().unwrap_or_default() <= MAX_BODY as u64,
            "Payroof allocation response too large"
        );
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(reqwest::Error::without_url)
            .context("could not read Payroof allocation response")?
        {
            ensure!(
                chunk.len() <= MAX_BODY - body.len(),
                "Payroof allocation response too large"
            );
            body.extend_from_slice(&chunk);
        }
        allocated_address(&body, &self.project, reference, chain)
    }

    /// Authenticate a delivery. Record `Event::id` durably with processing to
    /// deduplicate retries that are legitimately signed within the time window.
    pub fn verify(&self, headers: &HeaderMap, body: &[u8]) -> Result<Event> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .context("system clock is before the Unix epoch")?
            .as_secs();
        self.verify_at(headers, body, now)
    }

    fn verify_at(&self, headers: &HeaderMap, body: &[u8], now: u64) -> Result<Event> {
        ensure!(body.len() <= MAX_BODY, "Payroof webhook body too large");
        let id = one_header(headers, "payroof-id")?;
        ensure!(
            id.strip_prefix("evt_").is_some_and(opaque_id),
            "invalid Payroof event ID"
        );
        let timestamp = one_header(headers, "payroof-timestamp")?;
        ensure!(
            timestamp.len() <= 20 && decimal(timestamp),
            "invalid Payroof timestamp"
        );
        let seconds: u64 = timestamp.parse().context("invalid Payroof timestamp")?;
        ensure!(
            now.abs_diff(seconds) <= WEBHOOK_WINDOW,
            "Payroof webhook timestamp outside tolerance"
        );
        let signature = one_header(headers, "payroof-signature")?
            .strip_prefix("v1=")
            .ok_or_else(|| anyhow!("invalid Payroof signature version"))?;
        let mut expected = [0u8; 32];
        hex::decode_to_slice(signature, &mut expected)
            .map_err(|_| anyhow!("invalid Payroof signature encoding"))?;

        let mut mac =
            Hmac::<Sha256>::new_from_slice(&self.key).map_err(|_| anyhow!("invalid HMAC key"))?;
        mac.update(timestamp.as_bytes());
        mac.update(b".");
        mac.update(body);
        mac.verify_slice(&expected)
            .map_err(|_| anyhow!("Payroof webhook signature mismatch"))?;

        let mut event: Event =
            serde_json::from_slice(body).context("invalid Payroof event JSON")?;
        ensure!(event.id == id, "Payroof event ID mismatch");
        ensure!(
            event.project == self.project,
            "Payroof event project mismatch"
        );
        ensure!(
            matches!(event.event.as_str(), "seen" | "confirmed")
                && opaque_id(&event.transfer)
                && valid_reference(&event.reference)
                && asset_chain(&event.asset) == Some(event.chain.as_str())
                && valid_address(&event.address)
                && event.amount.len() <= 78
                && decimal(&event.amount),
            "invalid Payroof event fields"
        );
        event.address.make_ascii_lowercase();
        Ok(event)
    }
}

fn allocated_address(body: &[u8], project: &str, reference: &str, chain: &str) -> Result<String> {
    let allocation: Allocation =
        serde_json::from_slice(body).context("invalid Payroof allocation response")?;
    ensure!(
        allocation.project == project && allocation.reference == reference,
        "Payroof allocation project or reference mismatch"
    );
    let mut matches = allocation
        .destinations
        .into_iter()
        .filter(|destination| destination.chain == chain);
    let destination = matches
        .next()
        .ok_or_else(|| anyhow!("Payroof allocation has no destination for requested chain"))?;
    ensure!(matches.next().is_none(), "duplicate Payroof destination");
    ensure!(
        valid_address(&destination.address),
        "invalid Payroof address"
    );
    Ok(destination.address.to_ascii_lowercase())
}

fn credential(raw: &str, prefix: &str) -> Result<[u8; 32]> {
    let value = raw
        .strip_prefix(prefix)
        .filter(|value| value.len() == 43)
        .ok_or_else(|| anyhow!("invalid credential format"))?;
    let mut key = [0u8; 32];
    ensure!(
        URL_SAFE_NO_PAD.decode_slice(value, &mut key).ok() == Some(key.len()),
        "invalid credential encoding"
    );
    Ok(key)
}

fn one_header<'a>(headers: &'a HeaderMap, name: &'static str) -> Result<&'a str> {
    let values = headers.get_all(name);
    let mut iter = values.iter();
    let value = iter
        .next()
        .ok_or_else(|| anyhow!("missing {name} header"))?;
    ensure!(iter.next().is_none(), "duplicate {name} header");
    value
        .to_str()
        .with_context(|| format!("invalid {name} header"))
}

fn valid_project(project: &str) -> bool {
    !project.is_empty()
        && project.len() <= 63
        && !project.starts_with('-')
        && !project.ends_with('-')
        && project
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn valid_reference(reference: &str) -> bool {
    !reference.is_empty()
        && reference.len() <= 128
        && reference
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
}

fn opaque_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn decimal(value: &str) -> bool {
    !value.is_empty()
        && (value.len() == 1 || !value.starts_with('0'))
        && value.bytes().all(|b| b.is_ascii_digit())
}

fn valid_address(address: &str) -> bool {
    address.strip_prefix("0x").is_some_and(|value| {
        value.len() == 40
            && value.bytes().all(|b| b.is_ascii_hexdigit())
            && value.bytes().any(|b| b != b'0')
    })
}

fn supported_chain(chain: &str) -> bool {
    matches!(
        chain,
        "eip155:1" | "eip155:8453" | "eip155:137" | "eip155:42161" | "eip155:56" | "eip155:31337"
    )
}

fn asset_chain(id: &str) -> Option<&str> {
    let (chain, asset) = id.split_once('/')?;
    let number = chain.strip_prefix("eip155:")?;
    if !decimal(number) || number == "0" || number.parse::<u64>().is_err() {
        return None;
    }
    if let Some(contract) = asset.strip_prefix("erc20:") {
        (valid_address(contract) && !contract.bytes().any(|b| b.is_ascii_uppercase()))
            .then_some(chain)
    } else {
        let coin = asset.strip_prefix("slip44:")?;
        (decimal(coin) && coin.parse::<u32>().is_ok()).then_some(chain)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Asset {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub chain: String,
    pub decimals: u8,
    #[serde(skip_serializing)]
    pub usd_cents: u64,
}

/// Parse merchant pricing as a JSON array. A missing `chain` is inferred from `id`.
pub fn assets(raw: &str) -> Result<Vec<Asset>> {
    let mut assets: Vec<Asset> =
        serde_json::from_str(raw).context("invalid Payroof assets JSON")?;
    let mut ids = HashSet::new();
    for (index, asset) in assets.iter_mut().enumerate() {
        let chain = asset_chain(&asset.id)
            .filter(|chain| supported_chain(chain))
            .ok_or_else(|| anyhow!("invalid asset ID at index {index}"))?;
        ensure!(
            asset.chain.is_empty() || asset.chain == chain,
            "asset chain mismatch at index {index}"
        );
        ensure!(ids.insert(asset.id.clone()), "duplicate Payroof asset ID");
        ensure!(
            !asset.label.is_empty()
                && asset.label.len() <= 64
                && asset.label == asset.label.trim()
                && !asset.label.chars().any(char::is_control),
            "invalid asset label at index {index}"
        );
        ensure!(
            asset.decimals <= MAX_DECIMALS && asset.usd_cents > 0,
            "invalid asset decimals or unit price at index {index}"
        );
        asset.chain = chain.to_owned();
    }
    Ok(assets)
}

impl Asset {
    /// Convert USD cents to base units, rounding up so a quote never undercharges.
    pub fn quote(&self, cents: u64) -> Result<u128> {
        ensure!(
            self.decimals <= MAX_DECIMALS && self.usd_cents > 0,
            "invalid asset decimals or unit price"
        );
        let price = u128::from(self.usd_cents);
        let mut units = u128::from(cents) / price;
        let mut remainder = u128::from(cents) % price;
        let overflow = || anyhow!("Payroof quote exceeds u128");
        // Multiply one decimal place at a time, without overflowing an
        // intermediate cents * 10^decimals when the final quote fits.
        for _ in 0..self.decimals {
            remainder *= 10; // remainder < price <= u64::MAX
            units = units
                .checked_mul(10)
                .and_then(|units| units.checked_add(remainder / price))
                .ok_or_else(overflow)?;
            remainder %= price;
        }
        units
            .checked_add(u128::from(remainder != 0))
            .ok_or_else(overflow)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const KEY: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";
    const NOW: u64 = 1793005112;
    const BODY: &[u8] = br#"{"id":"evt_example","event":"confirmed","transfer":"trf_example","project":"shop","reference":"ORDER-42","chain":"eip155:8453","asset":"eip155:8453/slip44:60","address":"0x1111111111111111111111111111111111111111","amount":"250000000000000000","transaction":"0x...","block":{"height":"42"}}"#;
    // Independent HMAC-SHA256 vector generated with Python's standard library.
    const SIGNATURE: &str = "v1=d87c9a2ce792a173ee051e4af4c4f5c74b5ba9e21c26843f6b96766de85b2c34";

    fn client(base: &str, project: &str) -> Result<Payroof> {
        Payroof::new(
            base,
            project.into(),
            format!("prf_{KEY}"),
            &format!("whsec_{KEY}"),
        )
    }

    fn headers() -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert("payroof-id", HeaderValue::from_static("evt_example"));
        headers.insert("payroof-timestamp", HeaderValue::from_static("1793005112"));
        headers.insert("payroof-signature", HeaderValue::from_static(SIGNATURE));
        headers
    }

    #[test]
    fn verifies_raw_body_with_inclusive_freshness_window() {
        let client = client("https://api.payroof.top", "shop").unwrap();
        for now in [NOW - 300, NOW, NOW + 300] {
            let event = client.verify_at(&headers(), BODY, now).unwrap();
            assert_eq!(event.id, "evt_example");
            assert_eq!(event.event, "confirmed");
            assert_eq!(event.transfer, "trf_example");
            assert_eq!(event.amount, "250000000000000000");
            assert_eq!(event.reference, "ORDER-42");
            assert_eq!(event.chain, "eip155:8453");
        }
        for now in [0, NOW - 301, NOW + 301, u64::MAX] {
            assert!(client.verify_at(&headers(), BODY, now).is_err());
        }
        let mut tampered = BODY.to_vec();
        tampered.push(b'\n'); // Still valid JSON; different signed bytes.
        assert!(client.verify_at(&headers(), &tampered, NOW).is_err());
    }

    #[test]
    fn rejects_project_id_and_ambiguous_auth_headers() {
        let wrong_project = client("https://api.payroof.top", "other").unwrap();
        assert!(wrong_project.verify_at(&headers(), BODY, NOW).is_err());
        let client = client("https://api.payroof.top", "shop").unwrap();
        let mut wrong_id = headers();
        wrong_id.insert("payroof-id", HeaderValue::from_static("evt_different"));
        assert!(client.verify_at(&wrong_id, BODY, NOW).is_err());
        for name in ["payroof-id", "payroof-timestamp", "payroof-signature"] {
            let mut duplicate = headers();
            duplicate.append(name, duplicate[name].clone());
            assert!(client.verify_at(&duplicate, BODY, NOW).is_err());
        }
        let mut changed_timestamp = headers();
        changed_timestamp.insert("payroof-timestamp", HeaderValue::from_static("1793005113"));
        assert!(client.verify_at(&changed_timestamp, BODY, NOW).is_err());
        assert!(
            client
                .verify_at(&headers(), &vec![0; MAX_BODY + 1], NOW)
                .is_err()
        );
    }

    #[test]
    fn validates_credentials_and_origin() {
        assert!(client("http://127.0.0.1:8080/", "my-shop-1").is_ok());
        assert!(client("http://[::1]:8080", "shop").is_ok());
        for base in [
            "http://api.payroof.top",
            "file:///tmp",
            "https://user:password@api.payroof.top",
            "https://api.payroof.top/v1",
            "https://api.payroof.top/?a=b",
            "https://api.payroof.top/#x",
        ] {
            assert!(client(base, "shop").is_err(), "{base}");
        }
        for project in ["", "Shop", "-shop", "shop-", "../shop", "shöp"] {
            assert!(client("https://api.payroof.top", project).is_err());
        }
        let token = format!("prf_{KEY}");
        let secret = format!("whsec_{KEY}");
        for invalid in ["prf_", "whsec_", KEY, "prf_invalid key"] {
            assert!(
                Payroof::new(
                    "https://api.payroof.top",
                    "shop".into(),
                    invalid.into(),
                    &secret
                )
                .is_err()
            );
            assert!(
                Payroof::new(
                    "https://api.payroof.top",
                    "shop".into(),
                    token.clone(),
                    invalid
                )
                .is_err()
            );
        }
    }

    #[test]
    fn selects_only_unique_valid_destination_for_requested_chain() {
        let address = "0xABCDEFabcdefABCDEFabcdefABCDEFabcdef1234";
        let mut response = json!({
            "project": "shop", "reference": "ORDER-42",
            "destinations": [
                {"chain": "eip155:1", "address": "0x1111111111111111111111111111111111111111"},
                {"chain": "eip155:8453", "address": address}
            ]
        });
        let body = response.to_string();
        let read =
            |body: &str| allocated_address(body.as_bytes(), "shop", "ORDER-42", "eip155:8453");
        assert_eq!(read(&body).unwrap(), address.to_ascii_lowercase());
        assert!(allocated_address(body.as_bytes(), "shop", "other", "eip155:8453").is_err());
        assert!(allocated_address(body.as_bytes(), "other", "ORDER-42", "eip155:8453").is_err());
        assert!(allocated_address(body.as_bytes(), "shop", "ORDER-42", "eip155:56").is_err());
        response["destinations"][1]["address"] =
            json!("0x0000000000000000000000000000000000000000");
        assert!(read(&response.to_string()).is_err());
        response["destinations"][1]["address"] = json!(address);
        response["destinations"][0]["chain"] = json!("eip155:8453");
        assert!(read(&response.to_string()).is_err());
    }

    #[tokio::test]
    async fn allocation_sends_empty_authenticated_put_and_rejects_redirects() {
        use axum::{Json, Router, body::Bytes, response::Redirect, routing::put};

        let router = Router::new()
            .route(
                "/v1/projects/shop/references/ORDER~42",
                put(|headers: HeaderMap, body: Bytes| async move {
                    assert_eq!(headers[AUTHORIZATION], format!("Bearer prf_{KEY}"));
                    assert!(body.is_empty());
                    (StatusCode::CREATED, Json(json!({
                        "project": "shop", "reference": "ORDER~42",
                        "destinations": [{"chain": "eip155:8453", "address": "0x1111111111111111111111111111111111111111"}]
                    })))
                }),
            )
            .route(
                "/v1/projects/shop/references/REDIRECT",
                put(|| async { Redirect::temporary("/v1/projects/shop/references/ORDER~42") }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let client = client(&base, "shop").unwrap();
        assert_eq!(
            client.address("ORDER~42", "eip155:8453").await.unwrap(),
            "0x1111111111111111111111111111111111111111"
        );
        let error = client.address("REDIRECT", "eip155:8453").await.unwrap_err();
        assert!(error.to_string().contains("307"), "{error}");
        server.abort();
        assert!(server.await.unwrap_err().is_cancelled());
    }

    #[test]
    fn assets_require_canonical_ids_and_consistent_pricing() {
        assert!(assets("[]").unwrap().is_empty());
        let mut row = json!({"id": "eip155:31337/slip44:60", "label": "ETH", "usd_cents": 300_001, "decimals": 18});
        let parse = |row: &serde_json::Value| assets(&json!([row]).to_string());
        let parsed = parse(&row).unwrap();
        assert_eq!(parsed[0].chain, "eip155:31337");
        assert!(
            serde_json::to_value(&parsed[0])
                .unwrap()
                .get("usd_cents")
                .is_none()
        );
        assert!(assets(&json!([row, row]).to_string()).is_err());

        for id in [
            "eip155:1/slip44:60",
            "eip155:8453/slip44:60",
            "eip155:137/slip44:966",
            "eip155:42161/slip44:60",
            "eip155:56/slip44:714",
            "eip155:8453/erc20:0x833589fcd6edb6e08f4c7c32d4f71b54bda02913",
        ] {
            row["id"] = json!(id);
            assert!(parse(&row).is_ok(), "{id}");
        }
        for id in [
            "eip155:01/slip44:60",
            "eip155:1/slip44:060",
            "eip155:10/slip44:60",
            "eip155:1/erc20:0xabc",
            "eip155:1/erc20:0xAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "eip155:1/erc20:0x0000000000000000000000000000000000000000",
            "eip155:1/nft:60",
            "solana:1/slip44:501",
        ] {
            row["id"] = json!(id);
            assert!(parse(&row).is_err(), "{id}");
        }
        row["id"] = json!("eip155:1/slip44:60");
        row["chain"] = json!("eip155:8453");
        assert!(parse(&row).is_err());
        row["chain"] = json!("eip155:1");
        row["decimals"] = json!(37);
        assert!(parse(&row).is_err());
        row["decimals"] = json!(18);
        row["usd_cents"] = json!(0);
        assert!(parse(&row).is_err());
    }

    #[test]
    fn quotes_exactly_and_rounds_up_with_checked_output() {
        let mut asset = Asset {
            id: "eip155:1/slip44:60".into(),
            label: "ETH".into(),
            chain: "eip155:1".into(),
            decimals: 18,
            usd_cents: 300_000,
        };
        assert_eq!(asset.quote(0).unwrap(), 0);
        assert_eq!(asset.quote(300).unwrap(), 1_000_000_000_000_000);
        assert_eq!(asset.quote(1).unwrap(), 3_333_333_333_334);
        asset.decimals = 0;
        assert_eq!(asset.quote(1).unwrap(), 1);
        asset.decimals = 36;
        asset.usd_cents = u64::MAX;
        assert_eq!(asset.quote(u64::MAX).unwrap(), 10_u128.pow(36));
        asset.usd_cents = 1;
        assert!(asset.quote(u64::MAX).is_err());
        asset.usd_cents = 0;
        assert!(asset.quote(1).is_err());
    }
}
