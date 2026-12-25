-- What the shop said about the payment when the order was placed: its title
-- and instructions may change later. JSON.
ALTER TABLE sales_orders ADD COLUMN payment_info TEXT NOT NULL DEFAULT '{}';
