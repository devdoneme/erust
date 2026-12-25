// Reports, stock and registers, each only for who may use it.
import { $, amount, api, button, el, fill, num, onClick, onSubmit, row, run, say, t, time, translatePage }
    from '/pos/assets/common.js';

const PANELS = { reports: 'manage', stock: 'stock', registers: 'manage' };
const METHOD_NAMES = { cash: 'Cash', card: 'Card', transfer: 'Bank transfer' };
let places = [];
let current = '';

function table(title, heads, rows) {
    const box = el('div', '', { className: 'scroll' });
    const body = el('table');
    const head = el('tr');
    // A heading stands over its numbers.
    heads.forEach((h, i) => head.append(el('th', t(h), { className: rows[0]?.cells[i]?.className ?? '' })));
    body.append(head, ...rows);
    box.append(el('h2', t(title)), body);
    return box;
}
const placeName = (code) => places.find((p) => p.code === code)?.name ?? code;

// --- reports ---
async function reports() {
    const r = await api(`report?from=${$('from').value}&to=${$('to').value}`);
    const sessions = await api('sessions');
    const totals = (list) => list.map((x) => row(x.name, num(x.sales_count), num(amount(x.sales_total, x.currency_code)),
        num(amount(x.discount_total, x.currency_code)), num(amount(x.refund_total, x.currency_code)), num(amount(x.net_total, x.currency_code))));
    const heads = (first) => [first, 'Sales count', 'Sales total', 'Discount', 'Refunds', 'Net'];
    fill('report',
        table('By day', heads('Time'), totals(r.by_day)),
        table('By register', heads('Register'), totals(r.by_register)),
        table('By cashier', heads('Cashier'), totals(r.by_cashier)),
        table('By payment method', ['Name', 'Paid', 'Refunds', 'Net'], r.by_method.map((x) => row(t(METHOD_NAMES[x.name]),
            num(amount(x.paid, x.currency_code)), num(amount(x.refunded, x.currency_code)), num(amount(x.net_total, x.currency_code))))),
        table('Best-selling products', ['SKU', 'Product', 'Sold'], r.top_products.map((p) => row(p.sku, p.name, num(p.qty)))),
        table('Sessions', ['Register', 'Opened by', 'Opened', 'Closed', 'Counted cash', 'Difference'], sessions.map((s) => row(s.register,
            s.opened_by, time(s.opened_at), time(s.closed_at), num(s.counted_cash === null ? '' : amount(s.counted_cash, s.currency_code)),
            num(s.difference === null ? '' : amount(s.difference, s.currency_code))))));
}

// --- stock ---
async function stock() {
    places = await api('locations');
    const options = () => places.map((p) => el('option', p.name, { value: p.code }));
    const keep = ['move-from', 'move-to', 'count-place'].map((id) => [id, $(id).value]);
    fill('move-from', el('option', t('Supplier (goods received)'), { value: '' }), ...options());
    fill('move-to', ...options(), el('option', t('Written off'), { value: '' }));
    fill('count-place', ...options());
    for (const [id, value] of keep) if ([...$(id).options].some((o) => o.value === value)) $(id).value = value;
    const products = await api(`stock?q=${encodeURIComponent($('stock-q').value)}`);
    const moves = await api('stock/moves');
    const list = table('Stock', ['SKU', 'Product'], products.map((p) => {
        const pick = button(p.sku, () => { $('move-sku').value = p.sku; $('count-sku').value = p.sku; });
        return row(pick, p.name, ...places.map((l) => num(p.held[l.code] ? `${p.qty[l.code]} (${t('held')} ${p.held[l.code]})` : p.qty[l.code] ?? 0)));
    }));
    list.querySelector('tr').append(...places.map((p) => el('th', p.name, { className: 'number' })));
    fill('stock-list', list);
    fill('stock-moves', table('Latest movements', ['Time', 'Product', 'Quantity', 'From place', 'To place', 'Reason', 'User'], moves.map((m) =>
        row(time(m.created_at), m.name, num(m.qty), m.from ? placeName(m.from) : '', m.to ? placeName(m.to) : '', m.reason, m.username))));
}
onSubmit('stock-find', stock);
onSubmit('move', async () => {
    await api('stock/moves', {
        from: $('move-from').value || null, to: $('move-to').value || null, reason: $('move-reason').value,
        items: [{ sku: $('move-sku').value, qty: Number($('move-qty').value) }],
    });
    $('move-qty').value = '';
    await stock();
    say(t('Saved.'));
});
onSubmit('count', async () => {
    await api('stock/counts', {
        location: $('count-place').value, reason: $('count-reason').value,
        items: [{ sku: $('count-sku').value, qty: Number($('count-qty').value) }],
    });
    $('count-qty').value = '';
    await stock();
    say(t('Saved.'));
});

// --- registers ---
const REGISTER = { code: 'r-code', name: 'r-name', store_code: 'r-store', country_id: 'r-country', region: 'r-region', postcode: 'r-postcode', stock_location: 'r-place',
    utc_offset_minutes: 'r-offset', address: 'r-address', telephone: 'r-phone', receipt_footer: 'r-footer' };
async function registers() {
    places = await api('locations');
    const place = $('r-place').value;
    fill('r-place', ...places.map((p) => el('option', p.name, { value: p.code })));
    if (place) $('r-place').value = place;
    const found = await api('registers');
    fill('register-list', table('Registers', ['Code', 'Name', 'Goods come from', 'Active', ''], found.map((r) =>
        row(r.code, r.name, placeName(r.stock_location), r.is_active ? '✓' : '', button(t('Edit'), () => {
            for (const [key, id] of Object.entries(REGISTER)) $(id).value = r[key];
            $('r-active').checked = r.is_active;
            $('r-name').focus();
        })))));
    fill('place-list', table('Stock places', ['Code', 'Name'], places.map((p) => row(p.code, p.name))));
}
onSubmit('place', async () => {
    await api('locations', { code: $('place-code').value, name: $('place-name').value });
    $('place').reset();
    await registers();
    say(t('Saved.'));
});
onSubmit('register', async () => {
    const values = Object.fromEntries(Object.entries(REGISTER).map(([key, id]) => [key, $(id).value]));
    values.utc_offset_minutes = Number(values.utc_offset_minutes);
    await api('registers', { register: { ...values, is_active: $('r-active').checked } });
    await registers();
    say(t('Saved.'));
});

const LOAD = { reports, stock, registers };
async function open(name) {
    current = name;
    for (const id of Object.keys(PANELS)) {
        $(id).hidden = id !== name;
        $(`to-${id}`).setAttribute('aria-pressed', id === name);
    }
    await LOAD[name]();
}
for (const id of Object.keys(PANELS)) onClick(`to-${id}`, () => open(id));
onSubmit('period', reports);
translatePage(() => current && run($(current), LOAD[current]));

run(document.body, async () => {
    const today = new Date(Date.now() - new Date().getTimezoneOffset() * 60000).toISOString().slice(0, 10);
    $('from').value = today;
    $('to').value = today;
    $('r-offset').value = -new Date().getTimezoneOffset();
    const { can } = await api('me');
    const allowed = Object.keys(PANELS).filter((id) => can.includes(PANELS[id]));
    for (const id of allowed) $(`to-${id}`).hidden = false;
    if (!allowed.length) throw new Error(t('You may not use this page.'));
    await open(allowed[0]);
});
