#!/usr/bin/env bash
#!/usr/bin/env bash
# Registers the two mock merchants on testnet and seeds an initial conversion
# rate between them. Idempotent: safe to re-run.
#
# Requires: scripts/deploy_testnet.sh to have been run (artifacts/ids.env).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

STELLAR=${STELLAR_BIN:-stellar}
NETWORK=${STELLAR_NETWORK:-testnet}
ADMIN_KEY=${PROTOCOL_ADMIN_KEY:-protocol_admin}
CAFE_A_KEY=${CAFE_A_KEY:-cafe_a}
CAFE_B_KEY=${CAFE_B_KEY:-cafe_b}

if [[ ! -f artifacts/ids.env ]]; then
  echo "error: artifacts/ids.env not found — run scripts/deploy_testnet.sh first"
  exit 1
fi
source artifacts/ids.env

CAFE_A="$($STELLAR keys address "$CAFE_A_KEY")"
CAFE_B="$($STELLAR keys address "$CAFE_B_KEY")"

# Per-merchant cap: 1000 points per customer per 24h window.
CAP=1000
WINDOW=86400

echo "==> Registering Cafe A (merchant=$CAFE_A, token=$TOKEN_A)"
$STELLAR contract invoke \
  --network "$NETWORK" \
  --source-account "$ADMIN_KEY" \
  --id "$POINTS_ISSUANCE" \
  -- register_merchant --merchant "$CAFE_A" --token "$TOKEN_A" --cap "$CAP" --cap_window_secs "$WINDOW"

echo "==> Registering Bookshop B (merchant=$CAFE_B, token=$TOKEN_B)"
$STELLAR contract invoke \
  --network "$NETWORK" \
  --source-account "$ADMIN_KEY" \
  --id "$POINTS_ISSUANCE" \
  -- register_merchant --merchant "$CAFE_B" --token "$TOKEN_B" --cap "$CAP" --cap_window_secs "$WINDOW"

# Conversion: 1 Cafe-A point = 0.8 Bookshop-B point (num=4, den=5).
RATE_NUM=${RATE_NUM:-4}
RATE_DEN=${RATE_DEN:-5}
echo "==> Setting conversion rate Cafe A -> Bookshop B: $RATE_NUM/$RATE_DEN"
$STELLAR contract invoke \
  --network "$NETWORK" \
  --source-account "$ADMIN_KEY" \
  --id "$SETTLEMENT" \
  -- set_rate --from "$CAFE_A" --to "$CAFE_B" --num "$RATE_NUM" --den "$RATE_DEN"

echo "==> Seeding done."
echo "   Cafe A points token : $TOKEN_A"
echo "   Bookshop B points token: $TOKEN_B"
echo "   rate A->B: $RATE_NUM/$RATE_DEN"