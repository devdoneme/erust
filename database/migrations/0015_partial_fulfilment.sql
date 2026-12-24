-- Partial invoices, shipments and credit memos (Magento_Sales).
ALTER TABLE sales_order_items ADD COLUMN qty_invoiced INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sales_order_items ADD COLUMN qty_shipped INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sales_order_items ADD COLUMN qty_refunded INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sales_order_items ADD COLUMN qty_canceled INTEGER NOT NULL DEFAULT 0;

-- Orders so far were always handled whole.
UPDATE sales_order_items SET
    qty_invoiced = qty_ordered * (SELECT o.invoiced FROM sales_orders o WHERE o.entity_id = order_id),
    qty_shipped = qty_ordered * (SELECT o.shipped FROM sales_orders o WHERE o.entity_id = order_id),
    qty_refunded = qty_ordered * (SELECT o.status = 'closed' FROM sales_orders o WHERE o.entity_id = order_id),
    qty_canceled = qty_ordered * (SELECT o.status = 'canceled' FROM sales_orders o WHERE o.entity_id = order_id);

-- Which bundle line took the components. Older rows get the order's bundle
-- line that has this component, or its first bundle line.
ALTER TABLE sales_order_components ADD COLUMN order_item_id INTEGER REFERENCES sales_order_items(item_id);
UPDATE sales_order_components SET order_item_id = COALESCE(
    (SELECT MIN(i.item_id) FROM sales_order_items i
        JOIN bundle_components b ON b.bundle_id = i.product_id AND b.child_id = sales_order_components.product_id
        WHERE i.order_id = sales_order_components.order_id),
    (SELECT MIN(i.item_id) FROM sales_order_items i JOIN products p ON p.id = i.product_id
        WHERE i.order_id = sales_order_components.order_id AND p.type_id = 'bundle'));

CREATE TABLE sales_invoices (
    entity_id INTEGER PRIMARY KEY AUTOINCREMENT,
    order_id INTEGER NOT NULL REFERENCES sales_orders(entity_id),
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    subtotal_cents INTEGER NOT NULL,
    discount_cents INTEGER NOT NULL,
    tax_cents INTEGER NOT NULL,
    shipping_cents INTEGER NOT NULL,
    grand_total_cents INTEGER NOT NULL
);
CREATE TABLE sales_creditmemos (
    entity_id INTEGER PRIMARY KEY AUTOINCREMENT,
    order_id INTEGER NOT NULL REFERENCES sales_orders(entity_id),
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    subtotal_cents INTEGER NOT NULL,
    discount_cents INTEGER NOT NULL,
    tax_cents INTEGER NOT NULL,
    shipping_cents INTEGER NOT NULL,
    grand_total_cents INTEGER NOT NULL
);
CREATE TABLE sales_shipments (
    entity_id INTEGER PRIMARY KEY AUTOINCREMENT,
    order_id INTEGER NOT NULL REFERENCES sales_orders(entity_id),
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    tracks TEXT NOT NULL DEFAULT '[]'
);
CREATE TABLE sales_document_items (
    kind TEXT NOT NULL CHECK (kind IN ('invoice', 'shipment', 'creditmemo')),
    document_id INTEGER NOT NULL,
    order_item_id INTEGER NOT NULL REFERENCES sales_order_items(item_id),
    qty INTEGER NOT NULL CHECK (qty > 0),
    PRIMARY KEY (kind, document_id, order_item_id)
);
