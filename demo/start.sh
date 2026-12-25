#!/bin/bash
# A demo of its own: database erust_demo (made again each time,
# unless started with --keep), the shop on
# port 34190, and three imitated marketplaces on http://localhost:34191.
# Nothing leaves this computer. Stop with Ctrl-C.
cd "$(dirname "$0")/.." || exit 1
set -e
lsof -nP -iTCP:34190 -iTCP:34191 -sTCP:LISTEN >/dev/null && { echo "The demo is already running (port 34190 or 34191 is in use)."; exit 1; }
docker compose up -d --wait 2>/dev/null || docker compose up -d
cargo build
if [ "$1" != --keep ]; then
    for sql in 'DROP DATABASE IF EXISTS erust_demo WITH (FORCE)' 'CREATE DATABASE erust_demo'; do
        docker compose exec -T postgres psql -U erust -d postgres -qc "$sql"
    done
    docker compose exec -T redis redis-cli DEL demo:stock >/dev/null
else
    export KEEP=1
fi
export DB_CONNECTION=pgsql DB_HOST=127.0.0.1 DB_PORT=55432 DB_USERNAME=erust DB_PASSWORD=erust DB_DATABASE=erust_demo
export APP_PORT=34190 APP_URL=http://localhost:34190 ADMIN_TOKEN=demo-only-token MAIL_DRIVER=log
export MEDIA_DIR=storage/media-demo
export REDIS_URL=redis://127.0.0.1:56379 REDIS_PREFIX=demo
export MEILISEARCH_URL=http://127.0.0.1:57700 MEILISEARCH_PREFIX=demo
export MODULES=shopee,tiktok,lazada FAKE=http://127.0.0.1:34191
export SHOPEE_API_URL=$FAKE/shopee-api SHOPEE_PARTNER_ID=11 SHOPEE_PARTNER_KEY=demo-shopee SHOPEE_SHOP_ID=22 SHOPEE_REFRESH_TOKEN=demo
export SHOPEE_WEBHOOK_URL=http://localhost:34190/api/v1/channels/shopee/webhook
export TIKTOK_API_URL=$FAKE/tiktok-api TIKTOK_AUTH_URL=$FAKE/tiktok-api TIKTOK_APP_KEY=demo TIKTOK_APP_SECRET=demo-tiktok TIKTOK_SHOP_CIPHER=c TIKTOK_REFRESH_TOKEN=demo
export LAZADA_API_URL=$FAKE/lazada-api LAZADA_AUTH_URL=$FAKE/lazada-api LAZADA_APP_KEY=demo LAZADA_APP_SECRET=demo-lazada LAZADA_REFRESH_TOKEN=demo
erust=target/debug/erust
$erust migrate >/dev/null
if [ "$1" != --keep ]; then
    $erust db:seed
    $erust catalog:reindex
    # Only for this demo database on this computer.
    ADMIN_PASSWORD=admin123 $erust admin:create demo
    ADMIN_PASSWORD=admin123 $erust admin:create admin
fi
trap 'kill $(jobs -p) 2>/dev/null' EXIT
$erust & $erust inventory:work & $erust schedule:work &
node demo/marketplaces.mjs &
wait
