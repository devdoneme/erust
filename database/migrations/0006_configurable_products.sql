CREATE TABLE product_relations (
    parent_id INTEGER NOT NULL REFERENCES products(id),
    child_id INTEGER NOT NULL REFERENCES products(id),
    PRIMARY KEY (parent_id, child_id)
);
