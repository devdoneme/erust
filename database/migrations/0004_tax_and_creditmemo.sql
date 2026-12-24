-- rate_bp is in basis points: 1000 = 10%.
CREATE TABLE tax_rates (
    country_id TEXT PRIMARY KEY COLLATE NOCASE,
    rate_bp INTEGER NOT NULL CHECK (rate_bp BETWEEN 0 AND 10000)
);

ALTER TABLE sales_orders ADD COLUMN tax_cents INTEGER NOT NULL DEFAULT 0;
