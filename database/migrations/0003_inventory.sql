-- One stock for the web shop, the shops and the marketplaces.
--
-- on_hand is what is physically there. Part of it is spoken for: committed to
-- orders not shipped yet, reserved for carts at the checkout. What is left can
-- be sold; the safety stock is kept back from online channels only.
ALTER TABLE stock_locations RENAME TO locations;
ALTER TABLE locations
    ADD COLUMN type TEXT NOT NULL DEFAULT 'store' CHECK (type IN ('warehouse', 'store')),
    ADD COLUMN is_active BOOLEAN NOT NULL DEFAULT TRUE;
UPDATE locations SET type = 'warehouse' WHERE id = 0;

CREATE TABLE inventory_levels (
    variant_id BIGINT NOT NULL REFERENCES products(id) ON DELETE CASCADE,
    -- 0 is what all online channels sell from.
    location_id BIGINT NOT NULL REFERENCES locations(id),
    on_hand BIGINT NOT NULL DEFAULT 0 CHECK (on_hand >= 0),
    committed BIGINT NOT NULL DEFAULT 0 CHECK (committed >= 0),
    reserved BIGINT NOT NULL DEFAULT 0 CHECK (reserved >= 0),
    safety_stock BIGINT NOT NULL DEFAULT 0 CHECK (safety_stock >= 0),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (variant_id, location_id),
    CONSTRAINT inventory_not_oversold CHECK (on_hand >= committed + reserved)
);
INSERT INTO inventory_levels (variant_id, location_id, on_hand) SELECT id, 0, qty FROM products WHERE qty > 0;
INSERT INTO inventory_levels (variant_id, location_id, on_hand) SELECT product_id, location_id, qty FROM location_stock;
DROP TABLE location_stock;

-- What online channels may still sell.
CREATE FUNCTION online_qty(variant BIGINT) RETURNS BIGINT LANGUAGE sql STABLE AS $$
    SELECT COALESCE((SELECT GREATEST(l.on_hand - l.committed - l.reserved - l.safety_stock, 0)
        FROM inventory_levels l WHERE l.variant_id = variant AND l.location_id = 0), 0) $$;

DROP VIEW store_products;
ALTER TABLE products DROP COLUMN qty;
CREATE VIEW store_products AS
SELECT s.id AS store_id, p.id, p.sku, COALESCE(v.name, p.name) AS name, r.price_cents,
    COALESCE(v.status, p.status) AS status, p.type_id, online_qty(p.id) AS qty, f.final_cents
FROM products p CROSS JOIN stores s
JOIN product_regular_prices r ON r.product_id = p.id AND r.website_id = s.website_id
JOIN product_prices f ON f.product_id = p.id AND f.website_id = s.website_id AND f.group_id = 0
LEFT JOIN product_store_values v ON v.product_id = p.id AND v.store_id = s.id
WHERE s.id = 0 OR EXISTS (SELECT 1 FROM product_websites w WHERE w.product_id = p.id AND w.website_id = s.website_id);

CREATE TABLE inventory_reservations (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    -- 'web:{cart}:{variant}', 'order:{item}:{variant}', 'shopee:{order}:{variant}'
    idempotency_key TEXT NOT NULL UNIQUE,
    variant_id BIGINT NOT NULL REFERENCES products(id),
    location_id BIGINT NOT NULL REFERENCES locations(id),
    channel TEXT NOT NULL,
    external_order_id TEXT NOT NULL,
    order_item_id BIGINT REFERENCES sales_order_items(item_id),
    quantity BIGINT NOT NULL CHECK (quantity > 0),
    -- The part that still counts in reserved (pending) or committed (confirmed).
    open_quantity BIGINT NOT NULL CHECK (open_quantity >= 0),
    -- Sold by a marketplace without being there. Not in committed, or the
    -- order could not be recorded; covered first when goods arrive.
    oversold BIGINT NOT NULL DEFAULT 0 CHECK (oversold >= 0),
    status TEXT NOT NULL CHECK (status IN ('pending', 'confirmed', 'fulfilled', 'released', 'expired')),
    expires_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK (open_quantity + oversold <= quantity),
    CHECK (status <> 'pending' OR expires_at IS NOT NULL)
);
CREATE INDEX reservations_pending ON inventory_reservations (expires_at) WHERE status = 'pending';
CREATE INDEX reservations_oversold ON inventory_reservations (variant_id, created_at) WHERE oversold > 0;
CREATE INDEX reservations_item ON inventory_reservations (order_item_id) WHERE order_item_id IS NOT NULL;
CREATE INDEX reservations_order ON inventory_reservations (channel, external_order_id);

-- Every change of on_hand; the changes of a level add up to it.
CREATE TABLE inventory_ledger (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    variant_id BIGINT NOT NULL REFERENCES products(id),
    location_id BIGINT NOT NULL REFERENCES locations(id),
    delta_on_hand BIGINT NOT NULL CHECK (delta_on_hand <> 0),
    balance_after BIGINT NOT NULL,
    reason TEXT NOT NULL CHECK (reason IN ('pos_sale', 'order_shipped', 'stock_in', 'return', 'adjustment')),
    reference_id TEXT NOT NULL DEFAULT '',
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX inventory_ledger_level ON inventory_ledger (variant_id, location_id, id);
INSERT INTO inventory_ledger (variant_id, location_id, delta_on_hand, balance_after, reason, reference_id)
SELECT variant_id, location_id, on_hand, on_hand, 'adjustment', 'migration' FROM inventory_levels WHERE on_hand > 0;

CREATE TABLE inventory_alerts (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    kind TEXT NOT NULL,
    variant_id BIGINT NOT NULL REFERENCES products(id),
    channel TEXT NOT NULL,
    external_order_id TEXT NOT NULL,
    quantity BIGINT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    -- Set when the missing units arrived or the order was cancelled.
    resolved_at TIMESTAMPTZ,
    UNIQUE (kind, channel, external_order_id, variant_id)
);

CREATE TABLE channel_listings (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    variant_id BIGINT NOT NULL REFERENCES products(id),
    channel TEXT NOT NULL CHECK (channel IN ('web', 'pos', 'shopee', 'tiktok', 'lazada')),
    external_item_id TEXT NOT NULL,
    -- '' when the item has no variants there.
    external_sku_id TEXT NOT NULL DEFAULT '',
    -- NULL leaves the price to the marketplace's own pages.
    channel_price_cents BIGINT CHECK (channel_price_cents > 0),
    sync_enabled BOOLEAN NOT NULL DEFAULT TRUE,
    last_synced_at TIMESTAMPTZ,
    last_synced_qty BIGINT,
    last_error TEXT,
    UNIQUE (channel, external_item_id, external_sku_id),
    UNIQUE (variant_id, channel)
);

CREATE TABLE outbox_events (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    aggregate_type TEXT NOT NULL,
    aggregate_id BIGINT NOT NULL,
    event_type TEXT NOT NULL,
    payload JSONB NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'processed', 'failed')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX outbox_pending ON outbox_events (id) WHERE status = 'pending';

-- Written with the change itself, so neither can happen without the other.
-- Only variants that are listed somewhere have anyone to tell.
CREATE FUNCTION inventory_changed() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO outbox_events (aggregate_type, aggregate_id, event_type, payload)
    SELECT 'variant', NEW.variant_id, 'STOCK_CHANGED', jsonb_build_object('variant_id', NEW.variant_id)
    WHERE EXISTS (SELECT 1 FROM channel_listings c WHERE c.variant_id = NEW.variant_id AND c.sync_enabled);
    RETURN NULL;
END $$;
CREATE TRIGGER inventory_levels_changed
    AFTER UPDATE OF on_hand, committed, reserved, safety_stock ON inventory_levels FOR EACH ROW
    WHEN (NEW.location_id = 0 AND NEW.on_hand - NEW.committed - NEW.reserved - NEW.safety_stock
        <> OLD.on_hand - OLD.committed - OLD.reserved - OLD.safety_stock)
    EXECUTE FUNCTION inventory_changed();
CREATE TRIGGER inventory_levels_new AFTER INSERT ON inventory_levels FOR EACH ROW
    WHEN (NEW.location_id = 0) EXECUTE FUNCTION inventory_changed();
CREATE FUNCTION listing_changed() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO outbox_events (aggregate_type, aggregate_id, event_type, payload)
    VALUES ('variant', NEW.variant_id, 'PRICE_CHANGED', jsonb_build_object('variant_id', NEW.variant_id)),
           ('variant', NEW.variant_id, 'STOCK_CHANGED', jsonb_build_object('variant_id', NEW.variant_id));
    RETURN NULL;
END $$;
CREATE TRIGGER channel_listings_changed
    AFTER INSERT OR UPDATE OF variant_id, external_item_id, external_sku_id, channel_price_cents, sync_enabled ON channel_listings
    FOR EACH ROW WHEN (NEW.sync_enabled) EXECUTE FUNCTION listing_changed();

-- What marketplaces sent, kept until it is processed.
CREATE TABLE channel_events (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    channel TEXT NOT NULL,
    external_order_id TEXT NOT NULL,
    body_hash TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'processed', 'failed')),
    attempts BIGINT NOT NULL DEFAULT 0,
    next_attempt_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    error TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (channel, body_hash)
);
CREATE INDEX channel_events_pending ON channel_events (next_attempt_at) WHERE status = 'pending';

CREATE TABLE channel_orders (
    channel TEXT NOT NULL,
    external_order_id TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('open', 'shipped', 'cancelled')),
    -- The marketplace's own word for it.
    external_status TEXT NOT NULL,
    -- Lines sold there that no listing here matches.
    unknown_lines JSONB NOT NULL DEFAULT '[]'::JSONB,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (channel, external_order_id)
);

-- Tokens change every few hours, so they cannot stay in .env. seed is the
-- fingerprint of the .env token they came from: a new one there replaces them.
CREATE TABLE channel_tokens (
    channel TEXT PRIMARY KEY,
    seed TEXT NOT NULL,
    access_token TEXT NOT NULL,
    refresh_token TEXT NOT NULL,
    expires_at BIGINT NOT NULL
);
