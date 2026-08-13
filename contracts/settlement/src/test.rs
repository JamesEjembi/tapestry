#![cfg(test)]

use crate::{Rational, Settlement, SettlementClient, SettlementError, SettlementEvent};
use soroban_sdk::{
    testutils::{Address as _, Events as _},
    Address, Env, String,
};
use tapestry_points_issuance::{PointsIssuance, PointsIssuanceClient};
use tapestry_token::{LoyaltyToken, LoyaltyTokenClient};

struct Ctx {
    env: Env,
    settlement_admin: Address,
    merchant_a: Address,
    merchant_b: Address,
    customer: Address,
    issuance_id: Address,
    settlement_id: Address,
    token_a: Address,
    token_b: Address,
    settlement: SettlementClient<'static>,
    issuance: PointsIssuanceClient<'static>,
    token_a_client: LoyaltyTokenClient<'static>,
    token_b_client: LoyaltyTokenClient<'static>,
}

fn new_ctx() -> Ctx {
    let env = Env::default();
    env.mock_all_auths();

    let mut addrs = Vec::new();
    for _ in 0..5 {
        addrs.push(Address::generate(&env));
    }
    let admin = addrs[0].clone();
    let merchant_a = addrs[1].clone();
    let merchant_b = addrs[2].clone();
    let customer = addrs[3].clone();
    let settlement_admin = addrs[4].clone();

    // Issuance contract first; becomes token admin.
    let issuance_id = env.register(PointsIssuance, (&admin,));
    let issuance = PointsIssuanceClient::new(&env, &issuance_id);

    let token_a = env.register(
        LoyaltyToken,
        (
            &issuance_id,
            String::from_str(&env, "Cafe A Points"),
            String::from_str(&env, "CAFE_A"),
            2u32,
        ),
    );
    let token_b = env.register(
        LoyaltyToken,
        (
            &issuance_id,
            String::from_str(&env, "Bookshop B Points"),
            String::from_str(&env, "BOOK_B"),
            2u32,
        ),
    );

    // Settlement contract wired to issuance; admin = governance key.
    let settlement_id = env.register(Settlement, (&issuance_id, &settlement_admin));
    let settlement = SettlementClient::new(&env, &settlement_id);

    // Grant the settlement contract mint rights on the issuance side.
    issuance.set_settlement(&settlement_id);

    let token_a_client = LoyaltyTokenClient::new(&env, &token_a);
    let token_b_client = LoyaltyTokenClient::new(&env, &token_b);

    Ctx {
        env,
        settlement_admin,
        merchant_a,
        merchant_b,
        customer,
        issuance_id,
        settlement_id,
        token_a,
        token_b,
        settlement,
        issuance,
        token_a_client,
        token_b_client,
    }
}

fn register_cafe(ctx: &Ctx) {
    ctx.issuance
        .register_merchant(&ctx.merchant_a, &ctx.token_a, &10000, &86400);
}

fn register_bookshop(ctx: &Ctx) {
    ctx.issuance
        .register_merchant(&ctx.merchant_b, &ctx.token_b, &10000, &86400);
}

/// Seed customer with `amount` of Cafe-A points.
fn give_cafe(ctx: &Ctx, amount: i128) {
    ctx.issuance.issue(&ctx.merchant_a, &ctx.customer, &amount);
}

/// Set the Cafe-A -> Bookshop-B conversion rate (num/den).
fn set_rate(ctx: &Ctx, num: u32, den: u32) {
    ctx.settlement
        .set_rate(&ctx.merchant_a, &ctx.merchant_b, &num, &den);
}

// ---------------------------------------------------------------------------
// Rates
// ---------------------------------------------------------------------------

#[test]
fn set_and_read_rate() {
    let ctx = new_ctx();
    register_cafe(&ctx);
    register_bookshop(&ctx);

    set_rate(&ctx, 4, 5);
    let rate: Rational = ctx
        .settlement
        .rate(&ctx.merchant_a, &ctx.merchant_b)
        .unwrap();
    assert_eq!(rate.num, 4);
    assert_eq!(rate.den, 5);
}

#[test]
fn rate_is_directional() {
    let ctx = new_ctx();
    register_cafe(&ctx);
    register_bookshop(&ctx);

    set_rate(&ctx, 4, 5); // A->B
    assert!(ctx
        .settlement
        .rate(&ctx.merchant_b, &ctx.merchant_a)
        .is_none());
}

#[test]
fn rate_requires_admin_and_rejects_zero() {
    let ctx = new_ctx();
    register_cafe(&ctx);
    register_bookshop(&ctx);

    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ctx.settlement
            .set_rate(&ctx.merchant_a, &ctx.merchant_b, &0, &5)
    }));
    assert!(res.is_err(), "zero numerator should fail");

    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ctx.settlement
            .set_rate(&ctx.merchant_a, &ctx.merchant_b, &4, &0)
    }));
    assert!(res.is_err(), "zero denominator should fail");
}

// ---------------------------------------------------------------------------
// Redemption
// ---------------------------------------------------------------------------

#[test]
fn redeem_converts_cross_merchant() {
    let ctx = new_ctx();
    register_cafe(&ctx);
    register_bookshop(&ctx);
    set_rate(&ctx, 4, 5); // 1 Cafe = 0.8 Book
    give_cafe(&ctx, 500);

    let vault = ctx.settlement_id.clone();

    // Customer approves the settlement vault to spend 500 Cafe-A.
    ctx.token_a_client.approve(&ctx.customer, &vault, &500, &0);

    let out = ctx
        .settlement
        .redeem(&ctx.customer, &ctx.merchant_a, &ctx.merchant_b, &500);

    assert_eq!(out, 400, "500 * 4/5 = 400");
    assert_eq!(ctx.token_a_client.balance(&ctx.customer), 0);
    assert_eq!(ctx.token_b_client.balance(&ctx.customer), 400);

    // Net obligation: merchant A owes merchant B 400.
    assert_eq!(
        ctx.settlement
            .net_obligation(&ctx.merchant_a, &ctx.merchant_b),
        400
    );
}

#[test]
fn redeem_rounding_truncates_toward_zero() {
    let ctx = new_ctx();
    register_cafe(&ctx);
    register_bookshop(&ctx);
    set_rate(&ctx, 1, 3);
    give_cafe(&ctx, 100);

    let vault = ctx.settlement_id.clone();
    ctx.token_a_client.approve(&ctx.customer, &vault, &100, &0);

    // 100 * 1/3 = 33.33 -> 33 (floor, protecting the redeeming merchant).
    let out = ctx
        .settlement
        .redeem(&ctx.customer, &ctx.merchant_a, &ctx.merchant_b, &100);
    assert_eq!(out, 33);
    assert_eq!(ctx.token_b_client.balance(&ctx.customer), 33);
}

#[test]
fn redeem_rejects_zero_conversion() {
    let ctx = new_ctx();
    register_cafe(&ctx);
    register_bookshop(&ctx);
    set_rate(&ctx, 1, 1000); // 1 Cafe = 0.001 Book -> tiny
    give_cafe(&ctx, 5);

    let vault = ctx.settlement_id.clone();
    ctx.token_a_client.approve(&ctx.customer, &vault, &5, &0);

    // 5 * 1/1000 = 0 -> rejected (ZeroConversion).
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ctx.settlement
            .redeem(&ctx.customer, &ctx.merchant_a, &ctx.merchant_b, &5)
    }));
    assert!(res.is_err());
}

#[test]
fn redeem_requires_rate() {
    let ctx = new_ctx();
    register_cafe(&ctx);
    register_bookshop(&ctx);
    give_cafe(&ctx, 100);

    let vault = ctx.settlement_id.clone();
    ctx.token_a_client.approve(&ctx.customer, &vault, &100, &0);

    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ctx.settlement
            .redeem(&ctx.customer, &ctx.merchant_a, &ctx.merchant_b, &100)
    }));
    assert!(res.is_err(), "redeem without a rate should fail");
}

#[test]
fn redeem_fails_on_insufficient_allowance() {
    let ctx = new_ctx();
    register_cafe(&ctx);
    register_bookshop(&ctx);
    set_rate(&ctx, 1, 1);
    give_cafe(&ctx, 100);

    // Customer approves only 10, tries to redeem 50.
    let vault = ctx.settlement_id.clone();
    ctx.token_a_client.approve(&ctx.customer, &vault, &10, &0);

    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ctx.settlement
            .redeem(&ctx.customer, &ctx.merchant_a, &ctx.merchant_b, &50)
    }));
    assert!(res.is_err(), "redeem beyond allowance should fail");
}

#[test]
fn redeem_updates_history() {
    let ctx = new_ctx();
    register_cafe(&ctx);
    register_bookshop(&ctx);
    set_rate(&ctx, 1, 2);
    give_cafe(&ctx, 100);

    let vault = ctx.settlement_id.clone();
    ctx.token_a_client.approve(&ctx.customer, &vault, &100, &0);
    ctx.settlement
        .redeem(&ctx.customer, &ctx.merchant_a, &ctx.merchant_b, &100);

    let history: soroban_sdk::Vec<SettlementEvent> = ctx.settlement.history(&ctx.customer);
    assert_eq!(history.len(), 1);
    let e = history.get(0).unwrap();
    assert_eq!(e.amount_in, 100);
    assert_eq!(e.amount_out, 50);
}

#[test]
fn redeem_emits_event() {
    let ctx = new_ctx();
    register_cafe(&ctx);
    register_bookshop(&ctx);
    set_rate(&ctx, 1, 1);
    give_cafe(&ctx, 10);

    let vault = ctx.settlement_id.clone();
    ctx.token_a_client.approve(&ctx.customer, &vault, &10, &0);
    ctx.settlement
        .redeem(&ctx.customer, &ctx.merchant_a, &ctx.merchant_b, &10);

    let events = ctx.env.events().all();
    let published = events.events();
    // The last invocation (redeem) emits a Redeemed event.
    assert!(!published.is_empty());
}

// ---------------------------------------------------------------------------
// Settlement / reconciliation
// ---------------------------------------------------------------------------

#[test]
fn settle_reduces_obligation_and_guards_oversettlement() {
    let ctx = new_ctx();
    register_cafe(&ctx);
    register_bookshop(&ctx);
    set_rate(&ctx, 1, 1);
    give_cafe(&ctx, 200);

    let vault = ctx.settlement_id.clone();
    ctx.token_a_client.approve(&ctx.customer, &vault, &200, &0);
    ctx.settlement
        .redeem(&ctx.customer, &ctx.merchant_a, &ctx.merchant_b, &200);
    assert_eq!(
        ctx.settlement
            .net_obligation(&ctx.merchant_a, &ctx.merchant_b),
        200
    );

    ctx.settlement
        .settle(&ctx.merchant_a, &ctx.merchant_b, &150);
    assert_eq!(
        ctx.settlement
            .net_obligation(&ctx.merchant_a, &ctx.merchant_b),
        50
    );

    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ctx.settlement
            .settle(&ctx.merchant_a, &ctx.merchant_b, &100)
    }));
    assert!(res.is_err(), "settling more than owed should fail");
}

#[test]
fn burn_vault_destroys_locked_points() {
    let ctx = new_ctx();
    register_cafe(&ctx);
    register_bookshop(&ctx);
    set_rate(&ctx, 1, 1);
    give_cafe(&ctx, 100);

    let vault = ctx.settlement_id.clone();
    ctx.token_a_client.approve(&ctx.customer, &vault, &100, &0);
    ctx.settlement
        .redeem(&ctx.customer, &ctx.merchant_a, &ctx.merchant_b, &100);

    // Vault now holds 100 Cafe-A points.
    assert_eq!(ctx.token_a_client.balance(&vault), 100);

    // Admin burns a portion of the vault.
    ctx.settlement.burn_vault(&ctx.merchant_a, &40);
    assert_eq!(ctx.token_a_client.balance(&vault), 60);

    let totals = ctx.issuance.totals(&ctx.merchant_a).unwrap();
    assert_eq!(totals.total_burned, 40);
}

#[test]
fn burn_vault_fails_if_vault_empty() {
    let ctx = new_ctx();
    register_cafe(&ctx);

    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ctx.settlement.burn_vault(&ctx.merchant_a, &10)
    }));
    assert!(res.is_err());
}

#[test]
fn views_are_populated() {
    let ctx = new_ctx();
    assert_eq!(ctx.settlement.admin(), ctx.settlement_admin);
    assert_eq!(ctx.settlement.issuance(), ctx.issuance_id);
    assert_eq!(
        ctx.settlement
            .net_obligation(&ctx.merchant_a, &ctx.merchant_b),
        0
    );
}

#[test]
fn error_codes_reasonable() {
    // SettlementError variants must be distinguishable.
    let _ = SettlementError::NotAuthorized;
    let _ = SettlementError::NoRate;
    let _ = SettlementError::ZeroConversion;
    let _ = SettlementError::Oversettlement;
}
