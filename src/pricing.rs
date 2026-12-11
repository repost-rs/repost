use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::{Asset, Error, Result};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PaymentAmount {
    pub asset: String,
    pub amount: String,
}

pub(crate) fn decode_amounts(raw: &str) -> Result<Vec<PaymentAmount>> {
    serde_json::from_str(raw).map_err(|_| Error::internal())
}

pub(crate) fn decode_chains(raw: &str) -> Result<Vec<String>> {
    serde_json::from_str(raw).map_err(|_| Error::internal())
}

pub(crate) fn validate_chains(assets: &[Asset], chains: &[String]) -> Result<()> {
    let mut unique = HashSet::new();
    for chain in chains {
        if !unique.insert(chain) || !assets.iter().any(|asset| &asset.chain == chain) {
            return Err(Error::bad(
                "Choose distinct networks from the supported list.",
            ));
        }
    }
    Ok(())
}

pub(crate) fn validate_choices(
    assets: &[Asset],
    chains: Option<&[String]>,
    amounts: &[PaymentAmount],
) -> Result<()> {
    let mut unique = HashSet::new();
    for entry in amounts {
        if !unique.insert(&entry.asset)
            || !assets.iter().any(|asset| {
                asset.id == entry.asset && chains.is_none_or(|list| list.contains(&asset.chain))
            })
        {
            return Err(Error::bad(
                "Prices must use distinct tokens on accepted networks.",
            ));
        }
        if !valid_amount(&entry.amount) {
            return Err(Error::bad(
                "Enter a positive token amount within the supported range.",
            ));
        }
    }
    Ok(())
}

fn valid_amount(amount: &str) -> bool {
    !amount.starts_with('0')
        && amount.bytes().all(|b| b.is_ascii_digit())
        && amount.parse::<u128>().is_ok_and(|n| n > 0)
}

pub(crate) fn quote(asset: &Asset, chains: &[String], amounts: &[PaymentAmount]) -> Option<String> {
    if !chains.contains(&asset.chain) {
        return None;
    }
    amounts
        .iter()
        .find(|entry| entry.asset == asset.id && valid_amount(&entry.amount))
        .map(|entry| entry.amount.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_amounts_and_chain_opt_in_without_an_exchange_rate() {
        let assets = crate::payroof::assets(
            r#"[{"id":"eip155:8453/slip44:60","label":"ETH","decimals":18},
            {"id":"eip155:1/slip44:60","label":"ETH","decimals":18}]"#,
        )
        .unwrap();
        let chains = vec!["eip155:8453".into()];
        let mut amounts = vec![PaymentAmount {
            asset: assets[0].id.clone(),
            amount: "12345678910111213".into(),
        }];
        assert!(validate_chains(&assets, &chains).is_ok());
        assert!(validate_choices(&assets, Some(&chains), &amounts).is_ok());
        assert_eq!(
            quote(&assets[0], &chains, &amounts),
            Some(amounts[0].amount.clone())
        );
        assert_eq!(quote(&assets[1], &chains, &amounts), None);
        assert_eq!(quote(&assets[0], &chains, &[]), None);
        assert!(validate_choices(&assets, Some(&[]), &amounts).is_err());
        amounts.push(amounts[0].clone());
        assert!(validate_choices(&assets, Some(&chains), &amounts).is_err());
        for invalid in [
            "",
            "0",
            "01",
            "-1",
            "1.1",
            "340282366920938463463374607431768211456",
        ] {
            assert!(!valid_amount(invalid));
        }
    }
}
