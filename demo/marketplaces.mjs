// Plays Shopee, TikTok Shop and Lazada for demo/start.sh: answers the calls
// erust makes, sends it signed messages, and shows both sides on one page.
import http from 'node:http';
import { createHmac } from 'node:crypto';

const ERUST = 'http://localhost:34190';
const ADMIN = { authorization: `Bearer ${process.env.ADMIN_TOKEN}`, 'content-type': 'application/json' };
const sign = (key, text) => createHmac('sha256', key).update(text).digest('hex');
const wait = (ms) => new Promise((done) => setTimeout(done, ms));

const TEES = [['AO-DEN-M', 'Đen', 'M', 20], ['AO-DEN-L', 'Đen', 'L', 8], ['AO-TRANG-M', 'Trắng', 'M', 3]];
// item and sku numbers on each marketplace, by SKU here
const ids = Object.fromEntries(TEES.map(([sku], i) => [sku, { item: String(1000 + i), sku: String(2000 + i) }]));
const skuOf = (number) => Object.keys(ids).find((s) => ids[s].item === String(number) || ids[s].sku === String(number));
const shops = Object.fromEntries(['shopee', 'tiktok', 'lazada'].map((name) => [name, { stock: {}, price: {}, calls: 0, orders: {} }]));
const log = [];
const note = (text) => { log.unshift({ at: new Date().toLocaleTimeString('vi-VN'), text }); log.length = Math.min(log.length, 40); };
const NAMES = { shopee: 'Shopee', tiktok: 'TikTok Shop', lazada: 'Lazada' };

function told(name, number, kind, value) {
    const sku = skuOf(number);
    shops[name][kind][sku] = value;
    if (kind === 'stock') shops[name].calls++;
    note(`erust → ${NAMES[name]}: ${sku} ${kind === 'stock' ? 'còn' : 'giá'} ${value}`);
}

const STATES = { shopee: { open: 'READY_TO_SHIP', shipped: 'SHIPPED', cancelled: 'CANCELLED' },
    tiktok: { open: 'AWAITING_SHIPMENT', shipped: 'IN_TRANSIT', cancelled: 'CANCELLED' },
    lazada: { open: 'pending', shipped: 'shipped', cancelled: 'canceled' } };

function answer(path, query, body) {
    const token = { access_token: 'demo', refresh_token: 'demo', expire_in: 86400, expires_in: 86400 };
    const json = () => JSON.parse(body);
    if (path.startsWith('/shopee-api')) {
        if (path.endsWith('/access_token/get')) return { error: '', ...token };
        if (path.endsWith('/get_order_detail')) {
            const id = query.get('order_sn_list'), o = shops.shopee.orders[id];
            return { error: '', response: { order_list: o ? [{ order_sn: id, order_status: STATES.shopee[o.state],
                item_list: [{ item_id: +ids[o.sku].item, model_id: +ids[o.sku].sku, model_quantity_purchased: o.qty }] }] : [] } };
        }
        const b = json();
        if (b.stock_list) told('shopee', b.item_id, 'stock', b.stock_list[0].seller_stock[0].stock);
        if (b.price_list) told('shopee', b.item_id, 'price', b.price_list[0].original_price);
        return { error: '', response: { failure_list: [] } };
    }
    if (path.startsWith('/tiktok-api')) {
        if (path.endsWith('/token/refresh')) return { code: 0, data: { ...token, access_token_expire_in: 4102444800 } };
        if (path.endsWith('/orders')) {
            const id = query.get('ids'), o = shops.tiktok.orders[id];
            return { code: 0, data: { orders: o ? [{ id, status: STATES.tiktok[o.state],
                line_items: Array(o.qty).fill({ product_id: ids[o.sku].item, sku_id: ids[o.sku].sku }) }] : [] } };
        }
        const s = json().skus[0];
        if (s.inventory) told('tiktok', s.id, 'stock', s.inventory[0].quantity); else told('tiktok', s.id, 'price', +s.price.amount);
        return { code: 0, data: {} };
    }
    const form = new URLSearchParams(body);
    if (path.endsWith('/token/refresh')) return { code: '0', ...token };
    if (path.endsWith('/order/items/get')) {
        const o = shops.lazada.orders[query.get('order_id')];
        return { code: '0', data: o ? Array(o.qty).fill({ product_id: +ids[o.sku].item, sku_id: +ids[o.sku].sku, status: STATES.lazada[o.state] }) : [] };
    }
    const inner = (tag) => form.get('payload').match(new RegExp(`<${tag}>([^<]*)`))?.[1];
    if (inner('Price')) told('lazada', inner('SkuId'), 'price', +inner('Price')); else told('lazada', inner('SkuId'), 'stock', +inner('SellableQuantity'));
    return { code: '0' };
}

let count = 0;
async function tell(name, id, state) {
    const shop = shops[name];
    shop.orders[id].state = state;
    const now = Date.now() + ++count;
    const body = JSON.stringify({ shopee: { code: 3, shop_id: 22, timestamp: now, data: { ordersn: id, status: STATES.shopee[state] } },
        tiktok: { type: 1, timestamp: now, data: { order_id: id } }, lazada: { message_type: 0, timestamp: now, data: { trade_order_id: id } } }[name]);
    const authorization = { shopee: () => sign('demo-shopee', `${ERUST}/api/v1/channels/shopee/webhook|${body}`),
        tiktok: () => sign('demo-tiktok', 'demo' + body), lazada: () => sign('demo-lazada', 'demo' + body) }[name]();
    const r = await fetch(`${ERUST}/api/v1/channels/${name}/webhook`, { method: 'POST', headers: { authorization }, body });
    note(`${NAMES[name]} → erust: đơn ${id} (${shop.orders[id].sku} × ${shop.orders[id].qty}) ${{ open: 'mới', shipped: 'đã giao', cancelled: 'đã hủy' }[state]}${r.ok ? '' : ' - LỖI ' + r.status}`);
}
async function buy(name, sku, qty) {
    const id = String(260000 + ++count);
    shops[name].orders[id] = { sku, qty, state: 'open' };
    // The marketplace lowers its own number at once.
    shops[name].stock[sku] = Math.max(0, (shops[name].stock[sku] ?? 0) - qty);
    await tell(name, id, 'open');
}

async function api(method, path, body) {
    const r = await fetch(ERUST + path, { method, headers: ADMIN, body: body && JSON.stringify(body) });
    const value = await r.json();
    if (!r.ok) throw new Error(`${method} ${path}: ${value.message}`);
    return value;
}

async function setUp() {
    for (let i = 0; ; i++) {
        try { await fetch(ERUST); break; } catch (e) { if (i > 60) throw e; await wait(500); }
    }
    if (process.env.KEEP) return console.log('\nDemo, with its data as it was: http://localhost:34191\n');
    for (const [path, value] of [['base', 'VND'], ['default', 'VND'], ['allow', 'VND']])
        await api('PUT', '/rest/V1/config', { scope: 'default', scope_id: 0, path: `currency/options/${path}`, value });
    for (const [path, value] of [['general/store_information/name', 'Shop Demo'], ['general/locale/code', 'vi_VN'], ['carriers/flatrate/price', '30000'], ['payment/cashondelivery/active', '1']])
        await api('PUT', '/rest/V1/config', { scope: 'default', scope_id: 0, path, value });
    for (const [sku, price] of [['24-MB01', 850000], ['24-MB04', 690000]]) await api('POST', '/rest/V1/products', { product: { sku, price } });
    const tees = await api('POST', '/api/v1/categories', { name: 'Áo thun', attribute_schema: { required: ['chat_lieu', 'mau', 'size'],
        properties: { chat_lieu: { type: 'string', title: 'Chất liệu' }, mau: { type: 'string', title: 'Màu', 'x-variant': true }, size: { title: 'Cỡ', 'x-variant': true, enum: ['S', 'M', 'L', 'XL'] } } } });
    await api('POST', '/api/v1/products', { category_id: tees.id, name: 'Áo thun basic', specs: { chat_lieu: 'cotton' },
        variants: TEES.map(([sku, mau, size, qty], i) => ({ sku, barcode: `89300000000${i}`, base_price: 150000, qty, variant_options: { mau, size } })) });
    const cpu = await api('POST', '/api/v1/categories', { name: 'CPU', attribute_schema: { required: ['socket'],
        properties: { socket: { type: 'string' }, tdp: { type: 'integer' } } } });
    await api('POST', '/api/v1/products', { category_id: cpu.id, name: 'Core i5-13600K', specs: { socket: 'LGA1700', tdp: 125 }, variants: [{ sku: 'CPU-13600K', base_price: 7200000, qty: 6 }] });
    await api('POST', '/rest/V1/pos/registers', { register: { code: 'quay-1', name: 'Quầy 1', store_code: 'default', country_id: 'VN', stock_location: 'web', utc_offset_minutes: 420 } });
    const extra = { shopee: 10000, tiktok: 5000, lazada: 12000 };
    for (const name of Object.keys(shops)) for (const sku of Object.keys(ids))
        await api('POST', '/api/v1/channels/listings', { sku, channel: name, external_item_id: ids[sku].item, external_sku_id: ids[sku].sku, channel_price: 150000 + extra[name] });
    console.log('\nDemo: http://localhost:34191  (shop http://localhost:34190, admin /admin/login)\n');
}

async function state() {
    const levels = {};
    for (const sku of Object.keys(ids)) levels[sku] = (await api('GET', `/api/v1/inventory/levels/${sku}`))[0];
    return { levels, shops, log, alerts: await api('GET', '/api/v1/inventory/alerts') };
}

const PAGE = `<!doctype html><html lang="vi"><meta charset="utf-8"><meta name="viewport" content="width=device-width"><title>Demo đa sàn - erust</title><style>
body{font:15px/1.5 system-ui;margin:0 auto;max-width:1180px;padding:20px;color:#1c2430;background:#f6f7f9}h1{font-size:22px;margin:0}h2{font-size:16px;margin:0 0 8px}
a{color:#0b5cad}p{margin:4px 0 14px;color:#566}section{background:#fff;border:1px solid #dde1e6;border-radius:8px;padding:14px;margin-bottom:14px}
.shops{display:grid;grid-template-columns:repeat(auto-fit,minmax(330px,1fr));gap:14px}.shops section{margin:0}.shops{margin-bottom:14px}
table{border-collapse:collapse;width:100%}th,td{text-align:left;padding:5px 6px;border-bottom:1px solid #eceff2}th{font-weight:600;color:#566;font-size:13px}.n{text-align:right;font-variant-numeric:tabular-nums}
button{font:inherit;font-size:13px;padding:3px 9px;border:1px solid #b9c2cc;border-radius:5px;background:#fff;cursor:pointer}button:hover{background:#eef3f8}.big{font-weight:700}
.alert{background:#fdecea;border-color:#e6a39c}.log{font-size:13px;max-height:260px;overflow:auto}.log div{padding:2px 0}.log time{color:#788;margin-right:8px}</style>
<h1>Demo đa sàn</h1><p>Ba sàn dưới đây là <b>giả lập</b> trên máy này. Kho và xử lý đơn là erust thật.
<a href="${ERUST}/" target="_blank">Cửa hàng</a> · <a href="${ERUST}/pos" target="_blank">POS</a> · <a href="${ERUST}/pos/manage" target="_blank">Quản lý kho</a> · <a href="${ERUST}/admin" target="_blank">Admin</a></p>
<div id="alerts"></div><section><h2>Kho trong erust</h2><table id="levels"></table></section><div class="shops" id="shops"></div><section><h2>Nhật ký</h2><div class="log" id="log"></div></section>
<script>
const NAMES=${JSON.stringify(NAMES)};
async function act(path){await fetch(path,{method:'POST'});load()}
const vnd=n=>n==null?'…':Number(n).toLocaleString('vi-VN')+' ₫';
async function load(){
 const s=await(await fetch('/state')).json();
 document.getElementById('alerts').innerHTML=s.alerts.length?'<section class="alert"><b>Bán vượt tồn '+s.alerts.reduce((n,a)=>n+a.quantity,0)+' sản phẩm.</b> Nhập thêm hàng thì các đơn này được bù trước: '+s.alerts.map(a=>a.sku+' × '+a.quantity+' ('+NAMES[a.channel]+' '+a.order+')').join(', ')+'</section>':'';
 document.getElementById('levels').innerHTML='<tr><th>SKU<th class=n>Có trong kho<th class=n>Giữ cho đơn<th class=n>Giữ cho giỏ web<th class=n>Còn bán được<th></tr>'+Object.entries(s.levels).map(([k,l])=>'<tr><td>'+k+'<td class=n>'+l.on_hand+'<td class=n>'+l.committed+'<td class=n>'+l.reserved+'<td class="n big">'+l.available_online+'<td class=n><button onclick="act(\\'/receive/'+k+'\\')">Nhập thêm 5</button></tr>').join('');
 document.getElementById('shops').innerHTML=Object.entries(s.shops).map(([n,x])=>'<section><h2>'+NAMES[n]+'</h2><table><tr><th>SKU<th class=n>Giá<th class=n>Tồn trên sàn<th></tr>'+Object.keys(s.levels).map(k=>'<tr><td>'+k+'<td class=n>'+vnd(x.price[k])+'<td class="n big">'+(x.stock[k]??'…')+'<td class=n><button onclick="act(\\'/buy/'+n+'/'+k+'/1\\')">Mua</button> <button title="10 đơn cùng lúc" onclick="act(\\'/buy/'+n+'/'+k+'/10\\')">×10</button></tr>').join('')+'</table><p style="margin:8px 0 4px">erust đã gọi cập nhật tồn: '+x.calls+' lần</p>'+Object.entries(x.orders).filter(([,o])=>o.state==='open').slice(-4).reverse().map(([id,o])=>'<div>Đơn '+id+': '+o.sku+' × '+o.qty+' <button onclick="act(\\'/say/'+n+'/'+id+'/shipped\\')">Giao</button> <button onclick="act(\\'/say/'+n+'/'+id+'/cancelled\\')">Hủy</button></div>').join('')+'</section>').join('');
 const log=document.getElementById('log');log.replaceChildren(...s.log.map(l=>{const d=document.createElement('div'),t=document.createElement('time');t.textContent=l.at;d.append(t,l.text);return d}));
}
load();setInterval(load,1000)</script></html>`;

http.createServer(async (req, res) => {
    const url = new URL(req.url, 'http://x');
    let body = '';
    for await (const part of req) body += part;
    const send = (type, text) => { res.writeHead(200, { 'content-type': type }); res.end(text); };
    try {
        if (/^\/(shopee|tiktok|lazada)-api\//.test(url.pathname)) return send('application/json', JSON.stringify(answer(url.pathname, url.searchParams, body)));
        if (req.method === 'GET' && url.pathname === '/') return send('text/html; charset=utf-8', PAGE);
        if (req.method === 'GET' && url.pathname === '/state') return send('application/json', JSON.stringify(await state()));
        const [, what, name, sku, last] = url.pathname.split('/');
        if (req.method === 'POST' && what === 'receive' && ids[name])
            await api('POST', '/rest/V1/pos/stock/moves', { to: 'web', reason: 'Nhập demo', items: [{ sku: name, qty: 5 }] });
        else if (req.method === 'POST' && what === 'buy' && shops[name] && ids[sku])
            await Promise.all(Array.from({ length: Math.min(+last || 1, 10) }, () => buy(name, sku, 1)));
        else if (req.method === 'POST' && what === 'say' && shops[name]?.orders[sku] && ['shipped', 'cancelled'].includes(last)) await tell(name, sku, last);
        else { res.writeHead(404); return res.end(); }
        send('application/json', '{}');
    } catch (error) {
        console.error(`demo: ${error.message}`);
        res.writeHead(500);
        res.end();
    }
}).listen(34191, '127.0.0.1');
await setUp();
