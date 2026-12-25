// The cashier's screen. Prices, stock and totals always come from the server.
import { $, amount as money, api, button, el, fill, language, newId, num, onClick, onSubmit, row, run, say, t, time, translatePage }
    from '/pos/assets/common.js';

const METHODS = ['cash', 'card', 'transfer'];
const METHOD_NAMES = { cash: 'Cash', card: 'Card', transfer: 'Bank transfer' };
const PANELS = ['start', 'sell', 'return', 'drawer', 'history'];
const FIELDS = ['coupon', 'discount', 'discount-kind', 'note', ...METHODS];

let registers = [];
let register = null;
let sessionId = 0;
let currency = 'USD';
let can = [];
let cart = []; // { sku, name, qty }
let customer = null; // { id, name }
let quoted = null; // the server's totals for exactly this cart
let quoteRun = 0;
let returning = null;
// Kept until the server has answered, so trying again cannot sell twice.
let saleId = newId();
let returnId = newId();
const amount = (value) => money(value, currency);

function show(name) {
    for (const id of PANELS) $(id).hidden = id !== name;
    for (const id of ['sell', 'return', 'drawer', 'history']) {
        $(`to-${id}`).hidden = !sessionId;
        $(`to-${id}`).setAttribute('aria-pressed', id === name);
    }
    if (name === 'sell') $('q').focus();
}

// --- this browser tab remembers the sale, so a reload loses nothing ---
const fields = () => Object.fromEntries(FIELDS.map((id) => [id, $(id).value]));
function remember() {
    sessionStorage.setItem('pos', JSON.stringify({ sessionId, cart, customer, saleId, fields: fields() }));
}
function restore(saved) {
    cart = saved.cart;
    customer = saved.customer;
    for (const [id, value] of Object.entries(saved.fields)) if ($(id)) $(id).value = value;
}

// --- registers ---
const chosen = () => registers.find((r) => r.id === Number($('register').value));
function registerChanged() {
    const open = Boolean(chosen()?.open_session_id);
    $('opening-label').hidden = open;
    $('opening').disabled = open;
}
async function loadRegisters() {
    registers = (await api('registers')).filter((r) => r.is_active);
    fill('register', ...registers.map((r) =>
        el('option', r.name + (r.open_session_id ? ` (${t('open')})` : ''), { value: r.id })));
    registerChanged();
}
async function enter(chosenRegister, id) {
    currency = (await api(`sessions/${id}`)).currency_code;
    register = chosenRegister;
    sessionId = id;
    delete $('title').dataset.t;
    $('title').textContent = register.name;
    show('sell');
    await showParked();
    changed();
}
async function start() {
    const me = await api('me');
    can = me.can;
    $('discount-row').hidden = !can.includes('discount');
    $('to-manage').hidden = !can.includes('manage') && !can.includes('stock');
    await loadRegisters();
    const saved = JSON.parse(sessionStorage.getItem('pos') || 'null');
    const same = saved?.sessionId && registers.find((r) => r.open_session_id === saved.sessionId);
    if (same) {
        restore(saved);
        saleId = saved.saleId;
        return enter(same, saved.sessionId);
    }
    show('start');
    if (!registers.length) say(t('No register has been set up yet.'), true);
}
$('register').addEventListener('change', registerChanged);
onSubmit('start', async () => {
    const wanted = chosen();
    if (!wanted) return;
    const id = wanted.open_session_id
        || await api(`registers/${wanted.id}/open`, { opening_amount: Number($('opening').value) });
    await enter(wanted, id);
});

// --- the sale ---
function sale() {
    const discount = Number($('discount').value);
    return {
        request_id: saleId,
        items: cart.map(({ sku, qty }) => ({ sku, qty })),
        customer_id: customer?.id ?? null,
        coupon_code: $('coupon').value,
        note: $('note').value,
        discount: discount > 0 && can.includes('discount') ? { kind: $('discount-kind').value, value: discount } : null,
    };
}
function add(product) {
    const line = cart.find((l) => l.sku === product.sku);
    if (line) line.qty += 1;
    else cart.push({ sku: product.sku, name: product.name, qty: 1 });
    changed();
}
const paid = () => METHODS.reduce((sum, m) => sum + Number($(m).value), 0);

function draw() {
    const lines = cart.map((line) => {
        const qty = el('input', '', { type: 'number', min: 1, value: line.qty });
        qty.setAttribute('aria-label', t('Quantity of {0}', line.name));
        qty.addEventListener('change', () => {
            line.qty = Math.max(1, Math.floor(Number(qty.value)) || 1);
            changed();
        });
        const remove = button('×', () => {
            cart = cart.filter((l) => l !== line);
            changed();
        });
        remove.setAttribute('aria-label', t('Remove {0}', line.name));
        const priced = quoted?.items.find((i) => i.sku === line.sku);
        return row(line.name, qty, num(priced ? amount(priced.price) : ''), remove);
    });
    if (!cart.length) {
        // Says what to do, rather than an empty box.
        const hint = el('td', t('Scan a product or pick one from the search results.'), { colSpan: 4, className: 'empty' });
        const empty = el('tr');
        empty.append(hint);
        lines.push(empty);
    }
    fill('lines', ...lines);
    const rows = [];
    if (quoted) {
        rows.push(row(t('Subtotal'), num(amount(quoted.subtotal))));
        if (quoted.discount_amount) rows.push(row(t('Discount'), num(amount(quoted.discount_amount))));
        if (quoted.tax_amount) rows.push(row(t('Tax'), num(amount(quoted.tax_amount))));
        const total = row(t('Total'), num(amount(quoted.grand_total)));
        total.className = 'total';
        rows.push(total);
        const left = quoted.grand_total - paid();
        if (paid()) rows.push(row(t(left > 0 ? 'Still due' : 'Change'), num(amount(Math.abs(left)))));
    }
    fill('totals', ...rows);
    $('charge').disabled = !quoted;
    $('exact').disabled = !quoted;
    $('park').disabled = !cart.length;
    $('clear').disabled = !cart.length;
    $('customer-name').textContent = customer?.name ?? '';
    $('customer-chosen').hidden = !customer;
    $('customer-pick').hidden = Boolean(customer);
}

/// Asks for the price again after any change to the sale.
async function changed() {
    const mine = ++quoteRun;
    quoted = null;
    remember();
    draw();
    if (!cart.length || !sessionId) return;
    try {
        const result = await api(`sessions/${sessionId}/preview`, sale());
        // An answer for an older cart must not be charged.
        if (mine !== quoteRun) return;
        quoted = result;
        say('');
        draw();
    } catch (error) {
        if (mine === quoteRun) say(error.message, true);
    }
}
function clearSale() {
    saleId = newId();
    cart = [];
    customer = null;
    for (const id of FIELDS) if (id !== 'discount-kind') $(id).value = '';
    changed();
}
for (const id of ['coupon', 'discount', 'discount-kind', 'note']) $(id).addEventListener('change', changed);
for (const id of METHODS) $(id).addEventListener('input', () => { remember(); draw(); });
$('exact').addEventListener('click', () => {
    const other = Number($('card').value) + Number($('transfer').value);
    // Cents, as 0.1 + 0.2 is not 0.3.
    $('cash').value = Math.max(0, Math.round((quoted.grand_total - other) * 100) / 100);
    remember();
    draw();
});

onSubmit('search', async () => {
    const q = $('q').value.trim();
    if (!q) return;
    const found = await api(`products?register_id=${register.id}&q=${encodeURIComponent(q)}`);
    if (found.exact) {
        add(found.items[0]);
        $('q').value = '';
        fill('results');
        return;
    }
    if (!found.items.length) say(t('Nothing found.'), true);
    fill('results', ...found.items.map((p) => {
        const b = button(p.name, () => add(p));
        b.append(el('small', p.sku));
        if (p.price !== null) b.append(el('small', `${amount(p.price)}, ${t('{0} in stock', p.qty)}`));
        return b;
    }));
});

function receiptLink(order) {
    return el('a', t('Print receipt {0}', order), { href: `/pos/receipt/${order}?lang=${language()}`, target: '_blank' });
}
onSubmit('pay', async () => {
    if (!quoted) return;
    const payments = METHODS.map((method) => ({ method, amount: Number($(method).value) })).filter((p) => p.amount > 0);
    let receipt;
    try {
        receipt = await api(`sessions/${sessionId}/sales`, { ...sale(), grand_total: quoted.grand_total, payments });
    } catch (error) {
        // An earlier answer got lost and the sale was changed since: what is
        // on the screen has not been sold and may be sold under a new id.
        if (error.original?.startsWith('The earlier attempt')) {
            saleId = newId();
            remember();
        }
        throw error;
    }
    clearSale();
    fill('results');
    say(t('Sold. Change: {0}.', amount(receipt.change)));
    $('message').append(' ', receiptLink(receipt.order_id));
    $('q').focus();
});
document.addEventListener('keydown', (event) => {
    if ($('sell').hidden) return;
    if (event.key === 'F2') {
        event.preventDefault();
        $('q').select();
    } else if (event.key === 'F9') {
        event.preventDefault();
        if (quoted) $('pay').requestSubmit();
    }
});

// --- customers ---
function choose(found) {
    customer = found;
    $('customer-q').value = '';
    fill('customer-results');
    $('customer-new').hidden = true;
    changed();
}
onSubmit('customer-find', async () => {
    const found = await api(`customers?q=${encodeURIComponent($('customer-q').value)}`);
    if (!found.length) say(t('Nothing found.'), true);
    fill('customer-results', ...found.map((c) => {
        const b = button(c.name, () => choose({ id: c.id, name: c.name }));
        b.append(el('small', [c.telephone, c.email, c.group, t('{0} orders', c.orders_count)].filter(Boolean).join(', ')));
        return b;
    }));
});
onClick('customer-add', () => {
    $('customer-new').hidden = !$('customer-new').hidden;
    if (/^[+\d\s.-]+$/.test($('customer-q').value)) $('new-phone').value = $('customer-q').value.trim();
    $('new-name').focus();
});
onSubmit('customer-new', async () => {
    const name = $('new-name').value.trim();
    const id = await api('customers', { firstname: name, telephone: $('new-phone').value, email: $('new-email').value });
    $('customer-new').reset();
    choose({ id, name });
});
onClick('customer-remove', () => choose(null));

// --- parked sales ---
async function showParked() {
    const parked = await api(`registers/${register.id}/parked`);
    $('parked').hidden = !parked.length;
    fill('parked-list', ...parked.map((p) => {
        const take = button(`${p.label}, ${time(p.created_at)}`, async () => {
            if (cart.length) throw new Error(t('Finish or park the current sale first.'));
            try {
                restore(await api(`parked/${p.id}/take`, {}));
            } finally {
                await showParked();
            }
            changed();
        });
        const discard = button(t('Discard'), async () => {
            if (!confirm(t('Discard this parked sale?'))) return;
            await api(`parked/${p.id}/discard`, {});
            await showParked();
            say(t('The parked sale is discarded.'));
        });
        return row2(take, discard);
    }));
}
// A parked sale and its discard button, side by side.
function row2(...items) {
    const box = el('div', '', { className: 'parked-row' });
    box.append(...items);
    return box;
}
onClick('clear', () => {
    if (!confirm(t('Clear this sale and start again?'))) return;
    clearSale();
    say(t('The sale is cleared.'));
});
onClick('park', async () => {
    const label = customer?.name || cart.map((l) => `${l.qty} x ${l.name}`).join(', ').slice(0, 50);
    await api(`registers/${register.id}/parked`, { label, content: { cart, customer, fields: fields() } });
    clearSale();
    await showParked();
    say(t('The sale is parked.'));
});

// --- returns ---
async function findSale(order) {
    returning = await api(`sales/${Number(order)}`);
    returnId = newId();
    fill('returnable', ...returning.items.map((item) => {
        const left = item.qty - item.qty_refunded;
        const input = el('input', '', { type: 'number', min: 0, max: left, value: 0, disabled: !left });
        input.dataset.item = item.item_id;
        input.setAttribute('aria-label', t('Return {0}', item.name));
        return row(item.name, num(left), input);
    }));
    $('give-back').hidden = false;
}
onSubmit('find', () => findSale($('order').value));
onSubmit('give-back', async () => {
    const items = [...$('returnable').querySelectorAll('input')]
        .map((i) => ({ order_item_id: Number(i.dataset.item), qty: Number(i.value) })).filter((i) => i.qty > 0);
    if (!items.length) throw new Error(t('Enter a quantity for at least one item to return.'));
    const before = returning.refunds.length;
    const receipt = await api(`sessions/${sessionId}/refunds`, {
        request_id: returnId, order_id: returning.order_id, items, method: $('payout').value, restock: $('restock').checked,
    });
    $('give-back').hidden = true;
    say(t('Give back {0}.', amount(receipt.refunds.slice(before).reduce((sum, r) => sum + r.amount, 0))));
    $('message').append(' ', receiptLink(receipt.order_id));
});

// --- past sales ---
async function history() {
    const found = await api(`sales?register_id=${register.id}&q=${encodeURIComponent($('history-q').value)}`);
    fill('history-rows', ...found.map((s) => {
        const actions = el('span');
        actions.append(receiptLink(s.order_id), ' ', button(t('Return'), async () => {
            $('order').value = s.order_id;
            show('return');
            await findSale(s.order_id);
        }));
        return row(String(s.order_id), time(s.created_at), s.customer, num(money(s.grand_total, s.currency_code)), t(s.status), actions);
    }));
    show('history');
}
onSubmit('history-find', history);

// --- the drawer ---
async function drawer() {
    const r = await api(`sessions/${sessionId}`);
    fill('report',
        row(t('Opened by'), num(r.opened_by)), row(t('Sales count'), num(r.sales_count)),
        row(t('Sales total'), num(amount(r.sales_total))), row(t('Opening cash'), num(amount(r.opening_amount))),
        ...METHODS.map((m) => row(t('Paid: {0}', t(METHOD_NAMES[m])), num(amount(r.payments[m])))),
        ...METHODS.filter((m) => r.refunds[m]).map((m) => row(t('Refunded: {0}', t(METHOD_NAMES[m])), num(amount(-r.refunds[m])))),
        ...r.cash_moves.map((m) => row(m.reason, num(amount(m.amount)))),
        row(t('Expected cash'), num(amount(r.expected_cash))));
    show('drawer');
}
onSubmit('move', async () => {
    await api(`sessions/${sessionId}/cash`, { amount: Number($('move-amount').value), reason: $('move-reason').value });
    $('move').reset();
    await drawer();
});
onSubmit('close', async () => {
    if (cart.length) throw new Error(t('Finish or park the current sale first.'));
    const r = await api(`sessions/${sessionId}/close`, { counted_amount: Number($('counted').value), note: $('close-note').value });
    sessionId = 0;
    remember();
    $('close').reset();
    await loadRegisters();
    show('start');
    say(t('Session closed. Expected {0}, counted {1}, difference {2}.', amount(r.expected_cash), amount(r.counted_cash), amount(r.difference)));
});

onClick('to-sell', () => show('sell'));
onClick('to-return', () => { $('give-back').hidden = true; show('return'); });
onClick('to-drawer', drawer);
onClick('to-history', history);
translatePage(() => {
    draw();
    if (!$('drawer').hidden) run($('to-drawer'), drawer);
    if (!$('history').hidden) run($('to-history'), history);
    if (sessionId) run($('parked'), showParked);
});
run(document.body, start);
