//! The account figures the status line can show: from `OpenRouter` the
//! credit balance, what was spent today and this month, and what is left of
//! the key's own spending limit; from `AnonRouter` the balance alone.

use serde_json::Value;

use crate::Result;
use crate::client::Client;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Account {
    /// Credits bought minus credits used, in dollars.
    pub balance: f64,
    /// `None` where the provider does not tell.
    pub today: Option<f64>,
    pub month: Option<f64>,
    /// `None` when the key has no limit.
    pub key_limit_left: Option<f64>,
}

/// Reads `/credits` and `/key`.
///
/// # Errors
/// Fails when `OpenRouter` cannot be reached or refuses the key.
pub async fn fetch(client: &Client) -> Result<Account> {
    let (credits, key) = tokio::try_join!(client.get_json("/credits"), client.get_json("/key"))?;
    Ok(account_from(&credits, &key))
}

fn account_from(credits: &Value, key: &Value) -> Account {
    let number = |value: &Value| value.as_f64().unwrap_or(0.0);
    Account {
        balance: number(&credits["data"]["total_credits"])
            - number(&credits["data"]["total_usage"]),
        today: Some(number(&key["data"]["usage_daily"])),
        month: Some(number(&key["data"]["usage_monthly"])),
        key_limit_left: key["data"]["limit_remaining"].as_f64(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_figures_come_from_both_answers() {
        let credits = json!({"data": {"total_credits": 30.0, "total_usage": 28.25}});
        let key =
            json!({"data": {"usage_daily": 0.17, "usage_monthly": 4.07, "limit_remaining": null}});
        let account = account_from(&credits, &key);
        assert!((account.balance - 1.75).abs() < 1e-9);
        assert!((account.month.unwrap() - 4.07).abs() < 1e-9);
        assert_eq!(account.key_limit_left, None);
    }
}
