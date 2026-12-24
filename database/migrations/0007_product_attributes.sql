CREATE TABLE product_attributes (
    product_id INTEGER NOT NULL REFERENCES products(id),
    attribute_code TEXT NOT NULL,
    value TEXT NOT NULL,
    PRIMARY KEY (product_id, attribute_code)
);
