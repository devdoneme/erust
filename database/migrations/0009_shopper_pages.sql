-- The address the checkout starts with; at most one for each customer.
ALTER TABLE customer_addresses ADD COLUMN is_default BIGINT NOT NULL DEFAULT 0;
CREATE UNIQUE INDEX customer_addresses_default ON customer_addresses (customer_id) WHERE is_default = 1;
