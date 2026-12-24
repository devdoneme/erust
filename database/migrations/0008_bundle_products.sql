CREATE TABLE bundle_components (
    bundle_id INTEGER NOT NULL REFERENCES products(id),
    child_id INTEGER NOT NULL REFERENCES products(id),
    qty INTEGER NOT NULL CHECK (qty > 0),
    PRIMARY KEY (bundle_id, child_id)
);

-- What an order actually took from stock for its bundle lines.
CREATE TABLE sales_order_components (
    order_id INTEGER NOT NULL REFERENCES sales_orders(entity_id),
    product_id INTEGER NOT NULL REFERENCES products(id),
    qty INTEGER NOT NULL
);
