#![cfg_attr(target_family = "wasm", no_std)]
#![allow(deprecated)]

//! Tapestry Settlement contract.
//!
//! Owns cross-merchant conversion rules and the net-obligation ledger. A
//! redemption locks the *issuing* merchant's points into the settlement vault
//! (`token.transfer_from` with the customer's prior allowance), converts them
//! at the stored rate, and asks the points-issuance contract to credit the
//! *receiving* merchant's points to the customer.

use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, panic_with_error, vec, Address, Env,
    IntoVal, Symbol, Vec,
};

// ---------------------------------------------------------------------------
// Data model
// ---------------------------------------------------------------------------

#[contract]
pub struct Settlement;

#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DataKey {
    Admin,
    Issuance,
    Rate(Address, Address),       // from_merchant -> to_merchant
    Obligation(Address, Address), // from_merchant -> to_merchant
    EventIndex,
    /// Bounded ring buffer of `SettlementEvent`, newest first.
    History(Address), // keyed by customer for per-customer history
    HistorySeq(Address), // customer -> highest seq retained
}

#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rational {
    pub num: u32,
    pub den: u32,
}

#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettlementEvent {
    pub seq: u64,
    pub customer: Address,
    pub from_merchant: Address,
    pub to_merchant: Address,
    pub amount_in: i128,
    pub amount_out: i128,
}

#[contracterror]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettlementError {
    NotAuthorized = 1,
    NoRate = 2,
    ZeroRate = 3,
    NegativeAmount = 4,
    ZeroAmount = 5,
    ZeroConversion = 6,
    UnknownMerchant = 7,
    NotInitialized = 8,
    Oversettlement = 9,
}

const HISTORY_LIMIT: usize = 25;

// ---------------------------------------------------------------------------
// Contract
// ---------------------------------------------------------------------------

#[contractimpl]
impl Settlement {
    pub fn __constructor(env: Env, issuance: Address, admin: Address) {
        env.storage().instance().set(&DataKey::Issuance, &issuance);
        env.storage().instance().set(&DataKey::Admin, &admin);
    }

    // ------------------------------------------------------------------
    // Governance
    // ------------------------------------------------------------------

    /// Set/update the conversion rate so that 1 point of `from_merchant`
    /// converts to `num / den` points of `to_merchant`.
    ///
    /// Example: Café-A -> Bookshop-B at 0.8 means num=4, den=5.
    pub fn set_rate(env: Env, from: Address, to: Address, num: u32, den: u32) {
        let admin: Address = env.storage().instance().get(&DataKey::Admin).unwrap();
        admin.require_auth();

        if from == to {
            panic_with_error!(&env, SettlementError::ZeroRate);
        }
        if num == 0 || den == 0 {
            panic_with_error!(&env, SettlementError::ZeroRate);
        }

        let rate = Rational { num, den };
        env.storage()
            .persistent()
            .set(&DataKey::Rate(from.clone(), to.clone()), &rate);
        env.events()
            .publish((Symbol::new(&env, "RateUpdated"), from, to), (num, den));
    }

    /// Reduce the net obligation `from_merchant` owes `to_merchant` by
    /// `paid_amount` once the merchants reconcile off-chain (bank transfer,
    /// real cash, etc.). Guards against over-settlement.
    pub fn settle(env: Env, from: Address, to: Address, paid_amount: i128) {
        let admin: Address = env.storage().instance().get(&DataKey::Admin).unwrap();
        admin.require_auth();

        if paid_amount <= 0 {
            panic_with_error!(&env, SettlementError::ZeroAmount);
        }

        let key = DataKey::Obligation(from.clone(), to.clone());
        let current: i128 = env.storage().persistent().get(&key).unwrap_or(0);
        if paid_amount > current {
            panic_with_error!(&env, SettlementError::Oversettlement);
        }
        let remaining = current - paid_amount;
        env.storage().persistent().set(&key, &remaining);

        env.events().publish(
            (Symbol::new(&env, "Reconciled"), from, to),
            (paid_amount, remaining),
        );
    }

    /// Destroy `amount` of `merchant` points held in the settlement vault (the
    /// locked points backing redemptions). The vault is the settlement
    /// contract's own balance, so it can burn them directly; the
    /// points-issuance contract records the accounting and emits `Burned`.
    pub fn burn_vault(env: Env, merchant: Address, amount: i128) {
        let issuance: Address = env.storage().instance().get(&DataKey::Issuance).unwrap();
        if amount <= 0 {
            panic_with_error!(&env, SettlementError::ZeroAmount);
        }

        let token: Address = token_for(&env, &issuance, &merchant);
        let vault = env.current_contract_address();

        env.invoke_contract::<()>(
            &token,
            &Symbol::new(&env, "burn"),
            vec![&env, vault.clone().into_val(&env), amount.into_val(&env)],
        );

        env.invoke_contract::<()>(
            &issuance,
            &Symbol::new(&env, "burn"),
            vec![
                &env,
                merchant.into_val(&env),
                vault.into_val(&env),
                amount.into_val(&env),
            ],
        );
    }

    // ------------------------------------------------------------------
    // Cross-merchant redemption
    // ------------------------------------------------------------------

    /// Redeem `amount` of `from_merchant` points held by `customer`, crediting
    /// `to_merchant` points at the stored conversion rate.
    ///
    /// Auth requirements (dashboard submits these as one transaction):
    /// 1. `customer` signs this call;
    /// 2. `customer` previously approved the settlement vault as a spender on
    ///    the from-merchant token via `approve`.
    ///
    /// On success the from-points are locked in the vault, to-points are
    /// credited, and a `Redeemed` event plus history entry are recorded.
    pub fn redeem(
        env: Env,
        customer: Address,
        from_merchant: Address,
        to_merchant: Address,
        amount: i128,
    ) -> i128 {
        customer.require_auth();

        if amount <= 0 {
            panic_with_error!(&env, SettlementError::ZeroAmount);
        }

        let rate: Rational = env
            .storage()
            .persistent()
            .get(&DataKey::Rate(from_merchant.clone(), to_merchant.clone()))
            .unwrap_or_else(|| panic_with_error!(&env, SettlementError::NoRate));

        let converted = convert(&env, amount, &rate);
        if converted == 0 {
            panic_with_error!(&env, SettlementError::ZeroConversion);
        }

        let issuance: Address = env.storage().instance().get(&DataKey::Issuance).unwrap();

        // 1. Resolve the from-merchant token and lock the customer's points
        //    into the vault (requires customer allowance + settlement spender).
        let from_token: Address = token_for(&env, &issuance, &from_merchant);
        let vault = env.current_contract_address();
        env.invoke_contract::<()>(
            &from_token,
            &Symbol::new(&env, "transfer_from"),
            vec![
                &env,
                vault.clone().into_val(&env),
                customer.clone().into_val(&env),
                vault.clone().into_val(&env),
                amount.into_val(&env),
            ],
        );

        // 2. Credit the receiving merchant's points to the customer via the
        //    points-issuance contract (only the settlement contract can mint).
        env.invoke_contract::<()>(
            &issuance,
            &Symbol::new(&env, "credit"),
            vec![
                &env,
                to_merchant.clone().into_val(&env),
                customer.clone().into_val(&env),
                converted.into_val(&env),
            ],
        );

        // 3. Net-obligation ledger: from_merchant now owes to_merchant the
        //    converted value.
        let obl_key = DataKey::Obligation(from_merchant.clone(), to_merchant.clone());
        let net: i128 = env.storage().persistent().get(&obl_key).unwrap_or(0);
        env.storage().persistent().set(&obl_key, &(net + converted));

        // 4. History + event.
        let seq = next_seq(&env);
        let event = SettlementEvent {
            seq,
            customer: customer.clone(),
            from_merchant: from_merchant.clone(),
            to_merchant: to_merchant.clone(),
            amount_in: amount,
            amount_out: converted,
        };
        push_history(&env, &customer, &event);

        env.events().publish(
            (
                Symbol::new(&env, "Redeemed"),
                seq,
                customer,
                from_merchant,
                to_merchant,
            ),
            (amount, converted),
        );

        converted
    }

    // ------------------------------------------------------------------
    // Views
    // ------------------------------------------------------------------

    pub fn rate(env: Env, from: Address, to: Address) -> Option<Rational> {
        env.storage().persistent().get(&DataKey::Rate(from, to))
    }

    pub fn net_obligation(env: Env, from: Address, to: Address) -> i128 {
        env.storage()
            .persistent()
            .get(&DataKey::Obligation(from, to))
            .unwrap_or(0)
    }

    pub fn admin(env: Env) -> Address {
        env.storage().instance().get(&DataKey::Admin).unwrap()
    }

    pub fn issuance(env: Env) -> Address {
        env.storage().instance().get(&DataKey::Issuance).unwrap()
    }

    /// Latest up-to-25 redemption events for a customer, newest first.
    pub fn history(env: Env, customer: Address) -> Vec<SettlementEvent> {
        env.storage()
            .persistent()
            .get(&DataKey::History(customer))
            .unwrap_or_else(|| vec![&env])
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Integer (floor) conversion: `amount * num / den`, rejecting overflow at the
/// numerator via checked arithmetic.
fn convert(env: &Env, amount: i128, rate: &Rational) -> i128 {
    let num = i128::from(rate.num);
    let den = i128::from(rate.den);
    let scaled = amount
        .checked_mul(num)
        .unwrap_or_else(|| panic_with_error!(env, SettlementError::ZeroRate));
    scaled / den
}

fn token_for(env: &Env, issuance: &Address, merchant: &Address) -> Address {
    let res: Option<Address> = env.invoke_contract(
        issuance,
        &Symbol::new(env, "token_addr"),
        vec![env, merchant.clone().into_val(env)],
    );
    res.unwrap_or_else(|| panic_with_error!(env, SettlementError::UnknownMerchant))
}

fn next_seq(env: &Env) -> u64 {
    let idx: u64 = env
        .storage()
        .instance()
        .get(&DataKey::EventIndex)
        .unwrap_or(0);
    env.storage()
        .instance()
        .set(&DataKey::EventIndex, &(idx + 1));
    idx
}

fn push_history(env: &Env, customer: &Address, event: &SettlementEvent) {
    let mut history: Vec<SettlementEvent> = env
        .storage()
        .persistent()
        .get(&DataKey::History(customer.clone()))
        .unwrap_or_else(|| vec![env]);
    history.push_front(event.clone());
    if history.len() > HISTORY_LIMIT as u32 {
        history.pop_back();
    }
    env.storage()
        .persistent()
        .set(&DataKey::History(customer.clone()), &history);
}
#[cfg(test)]
mod test;
