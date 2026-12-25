// Shared by the cashier's screen and the shop's management page.
export const $ = (id) => document.getElementById(id);
export const el = (tag, text = '', props = {}) => Object.assign(document.createElement(tag), { textContent: text }, props);
export const fill = (parent, ...rows) => $(parent).replaceChildren(...rows);

/// A table row; `num(...)` marks a cell as a number.
export const num = (text) => ({ num: String(text) });
export const row = (...cells) => {
    const tr = el('tr');
    for (const cell of cells) {
        const td = el('td');
        if (cell && cell.num !== undefined) {
            td.className = 'number';
            td.append(cell.num);
        } else td.append(cell ?? '');
        tr.append(td);
    }
    return tr;
};
export const newId = () =>
    Array.from(crypto.getRandomValues(new Uint8Array(16)), (b) => b.toString(16).padStart(2, '0')).join('');

// --- language: the English text is the key ---
const VI = {
    'Point of sale': 'Bán hàng tại quầy', 'Sell': 'Bán hàng', 'Return': 'Trả hàng', 'Drawer': 'Két tiền', 'Sales': 'Đơn đã bán',
    'Manage': 'Quản lý', 'Admin': 'Quản trị', 'Open a register': 'Mở quầy', 'Register': 'Quầy',
    'Cash in the drawer': 'Tiền đầu ca trong két', 'Continue': 'Tiếp tục', 'Scan a barcode or search (F2)': 'Quét mã vạch hoặc tìm (F2)',
    'Product': 'Sản phẩm', 'Qty': 'SL', 'Price': 'Giá', 'Customer': 'Khách hàng', 'Phone, name or email': 'Số điện thoại, tên hoặc email',
    'New customer': 'Khách mới', 'Name': 'Tên', 'Phone': 'Số điện thoại', 'Email (optional)': 'Email (không bắt buộc)', 'Save': 'Lưu',
    'Remove': 'Bỏ', 'Coupon code': 'Mã giảm giá', 'Discount': 'Giảm giá', 'Percent': 'Phần trăm', 'Amount': 'Số tiền',
    'Note on the receipt': 'Ghi chú trên hóa đơn', 'Cash received': 'Tiền khách đưa', 'Exact cash': 'Đưa đủ tiền', 'Card': 'Thẻ',
    'Bank transfer': 'Chuyển khoản', 'Cash': 'Tiền mặt', 'Take payment (F9)': 'Thanh toán (F9)', 'Park this sale': 'Tạm giữ đơn',
    'Parked sales': 'Đơn tạm giữ', 'Receipt number': 'Số hóa đơn', 'Find': 'Tìm', 'Can be returned': 'Còn trả được',
    'Pay out by': 'Hoàn tiền bằng', 'Put back into stock': 'Nhập lại kho', 'Return the goods': 'Xác nhận trả hàng',
    'Cash in or out': 'Thu / chi tiền mặt', 'Amount (negative takes cash out)': 'Số tiền (số âm là chi ra)', 'Reason': 'Lý do',
    'Record': 'Ghi nhận', 'Close the session': 'Đóng ca', 'Counted cash': 'Tiền mặt đếm được', 'Note': 'Ghi chú',
    'Receipt number, phone or email': 'Số hóa đơn, số điện thoại hoặc email', 'Time': 'Thời gian', 'Total': 'Tổng cộng',
    'Status': 'Trạng thái', 'Cashier': 'Thu ngân', 'Print': 'In', 'Subtotal': 'Tạm tính', 'Tax': 'Thuế', 'Still due': 'Còn thiếu',
    'Change': 'Tiền thối', '{0} in stock': 'còn {0}', 'open': 'đang mở', 'Nothing found.': 'Không tìm thấy.',
    'No register has been set up yet.': 'Chưa có quầy nào. Hãy tạo quầy ở trang Quản lý.',
    'Sold. Change: {0}.': 'Đã bán. Tiền thối: {0}.', 'Print receipt {0}': 'In hóa đơn {0}', 'Give back {0}.': 'Hoàn cho khách {0}.',
    'The sale is parked.': 'Đã tạm giữ đơn.', 'Finish or park the current sale first.': 'Hãy bán xong hoặc tạm giữ đơn hiện tại trước.',
    'Opened by': 'Người mở ca', 'Sales count': 'Số đơn', 'Sales total': 'Tổng bán', 'Paid: {0}': 'Thu: {0}', 'Refunded: {0}': 'Hoàn: {0}',
    'Opening cash': 'Tiền đầu ca', 'Expected cash': 'Tiền mặt phải có', 'Quantity of {0}': 'Số lượng {0}', 'Remove {0}': 'Bỏ {0}',
    'Return {0}': 'Trả {0}', 'Session closed. Expected {0}, counted {1}, difference {2}.': 'Đã đóng ca. Phải có {0}, đếm được {1}, chênh lệch {2}.',
    'No connection. Nothing is lost: try again.': 'Mất kết nối. Dữ liệu vẫn còn, hãy thử lại.',
    'You are signed out. Sign in again in another tab, then try again.': 'Bạn đã bị đăng xuất. Đăng nhập lại ở tab khác rồi thử lại.',
    '{0} orders': '{0} đơn', 'complete': 'hoàn tất', 'closed': 'đã trả hết', 'processing': 'đang xử lý', 'holded': 'đang giữ',
    // management
    'Shop management': 'Quản lý cửa hàng', 'Reports': 'Báo cáo', 'Stock': 'Tồn kho', 'Registers': 'Quầy và kho', 'From': 'Từ ngày', 'To': 'Đến ngày',
    'From place': 'Từ kho', 'To place': 'Đến kho', 'Show': 'Xem', 'By day': 'Theo ngày', 'By register': 'Theo quầy', 'By cashier': 'Theo thu ngân', 'By payment method': 'Theo cách thanh toán',
    'Best-selling products': 'Sản phẩm bán chạy', 'Sessions': 'Các ca', 'Refunds': 'Hoàn trả', 'Net': 'Thực thu', 'Paid': 'Đã thu', 'Sold': 'Đã bán',
    'Opened': 'Mở lúc', 'Closed': 'Đóng lúc', 'Difference': 'Chênh lệch', 'Search products': 'Tìm sản phẩm', 'Receive or move goods': 'Nhập / chuyển hàng',
    'SKU': 'Mã SKU', 'Quantity': 'Số lượng', 'Supplier (goods received)': 'Nhà cung cấp (nhập hàng)', 'Written off': 'Xuất hủy', 'held': 'giữ',
    'Stock count': 'Kiểm kho', 'Place': 'Kho', 'Counted quantity': 'Số lượng đếm được', 'Latest movements': 'Lịch sử nhập / xuất',
    'Stock places': 'Các kho', 'Code': 'Mã', 'Add or rename a place': 'Thêm hoặc đổi tên kho', 'Add or change a register': 'Thêm hoặc sửa quầy',
    'Store view code': 'Mã store view', 'Country code': 'Mã quốc gia', 'State code (for taxes)': 'Mã bang (để tính thuế)', 'Postcode (for taxes)': 'Mã bưu chính (để tính thuế)', 'Goods come from': 'Lấy hàng từ kho', 'Address': 'Địa chỉ',
    'Text at the end of the receipt': 'Dòng cuối hóa đơn', 'Active': 'Đang dùng', 'Edit': 'Sửa', 'Saved.': 'Đã lưu.',
    'Minutes ahead of UTC': 'Lệch múi giờ so với UTC (phút)', 'User': 'Người làm', 'You may not use this page.': 'Bạn không có quyền dùng trang này.',
    'Clear sale': 'Hủy đơn đang bán', 'Clear this sale and start again?': 'Hủy đơn đang bán và làm lại từ đầu?', 'The sale is cleared.': 'Đã hủy đơn đang bán.',
    'Enter a quantity for at least one item to return.': 'Nhập số lượng cho ít nhất một sản phẩm cần trả.',
    'In stock': 'Còn hàng', 'By name': 'Theo tên', 'Price: low to high': 'Giá thấp đến cao', 'Price: high to low': 'Giá cao đến thấp',
    'Newest first': 'Mới nhất', 'Clear filters': 'Xóa lọc', 'Filter': 'Lọc', 'Price from': 'Giá từ', 'Price to': 'Giá đến',
    'All': 'Tất cả', 'All of {0}': 'Tất cả {0}', 'Order of products': 'Thứ tự sản phẩm', 'No product fits these filters.': 'Không có sản phẩm nào hợp với bộ lọc.',
    'Load more': 'Tải thêm', 'Less {0}': 'Bớt {0}', 'More {0}': 'Thêm {0}', 'Coupon and note': 'Mã giảm giá và ghi chú',
'Cancel the whole sale': 'Hủy cả đơn',
    'Cancel the whole sale and give back all of it?': 'Hủy cả đơn và hoàn lại toàn bộ cho khách?',
    'Discard': 'Bỏ','Discard this parked sale?': 'Bỏ đơn tạm giữ này?', 'The parked sale is discarded.': 'Đã bỏ đơn tạm giữ.',
    'Scan a product or pick one from the search results.': 'Quét mã hoặc chọn sản phẩm trong kết quả tìm kiếm.',
};
/// What the server answers, which is always in English.
const VI_ERRORS = [
    [/^Product (.+) is not available in the requested quantity\.$/, 'Sản phẩm {0} không đủ hàng.'],
    [/^Product (.+) is not available\.$/, 'Sản phẩm {0} hiện không bán.'],
    [/^(.+) is still due\.$/, 'Khách còn thiếu {0}.'],
    [/^The total is now (.+)\. Check it with the customer\.$/, 'Tổng tiền đã đổi thành {0}. Hãy báo lại khách.'],
    [/^The earlier attempt already went through: see receipt (\d+)\.$/, 'Lần gửi trước đã thành công: xem hóa đơn {0}.'],
    [/^The payments are more than what is due\.$/, 'Thẻ và chuyển khoản không được nhiều hơn số phải trả.'],
    [/^The coupon code isn't valid anymore\./, 'Mã giảm giá không hợp lệ.'],
    [/^There is not that much cash in the drawer\.$/, 'Két không đủ tiền mặt.'],
    [/^The session is closed or doesn't exist\.$/, 'Ca này đã đóng.'],
    [/^The register already has an open session\.$/, 'Quầy này đang có ca mở.'],
    [/^Close the register's session first\.$/, 'Hãy đóng ca của quầy này trước.'],
    [/^The sale doesn't exist\.$/, 'Không có hóa đơn này.'],
    [/^Item \d+ has (\d+) left to refund\.$/, 'Món này chỉ còn trả được {0}.'],
    [/^The order was not sold here or cannot be returned\.$/, 'Đơn này không bán tại quầy hoặc không còn trả được.'],
    [/^The parked sale has already been taken\.$/, 'Đơn tạm giữ này đã được lấy ra.'],
    [/^There already is a customer with this phone number or email\.$/, 'Số điện thoại hoặc email này đã có khách dùng.'],
    [/^The phone number is not valid\.$/, 'Số điện thoại không hợp lệ.'],
    [/^A name is required\.$/, 'Hãy nhập tên.'],
    [/^A phone number or an email address is required\.$/, 'Hãy nhập số điện thoại hoặc email.'],
    [/^Please enter a valid email address\.$/, 'Email không hợp lệ.'],
    [/^Downloads are sent by mail: enter the customer's address\.$/, 'Sản phẩm tải về cần email của khách.'],
    [/^The amount is not valid\.$/, 'Số tiền không hợp lệ.'],
    [/^No product with SKU (.+)\.$/, 'Không có sản phẩm mã {0}.'],
    [/^There are not (\d+) of (.+) there\.$/, 'Kho đó không đủ {0} sản phẩm {1}.'],
    [/^More of (.+) is set aside for orders\.$/, 'Số {0} đang giữ cho đơn hàng nhiều hơn số vừa đếm.'],
    [/^Choose two different places\.$/, 'Hãy chọn hai kho khác nhau.'],
    [/^Enter a valid quantity for every product\.$/, 'Số lượng không hợp lệ.'],
    [/isn't authorized to access this resource\.$/, 'Bạn không có quyền làm việc này.'],
];
let lang = localStorage.getItem('pos-lang') || (navigator.language.startsWith('vi') ? 'vi' : 'en');
export const language = () => lang;
const put = (text, values) => text.replace(/\{(\d)\}/g, (_, n) => values[n]);
export const t = (key, ...values) => put((lang === 'vi' && VI[key]) || key, values);
function explain(message) {
    if (lang === 'vi') {
        for (const [pattern, text] of VI_ERRORS) {
            const found = message.match(pattern);
            if (found) return put(text, found.slice(1));
        }
    }
    return message;
}

/// Translates every [data-t] element and sets up the language button.
/// `redraw` is called after a change, for what scripts have drawn.
export function translatePage(redraw) {
    const all = () => {
        document.documentElement.lang = lang;
        for (const e of document.querySelectorAll('[data-t]')) {
            e.dataset.t ||= e.textContent.trim();
            e.textContent = t(e.dataset.t);
        }
        $('lang').textContent = lang === 'vi' ? 'English' : 'Tiếng Việt';
    };
    $('lang').addEventListener('click', () => {
        lang = lang === 'vi' ? 'en' : 'vi';
        localStorage.setItem('pos-lang', lang);
        all();
        redraw();
    });
    all();
}

export const amount = (value, currency) => {
    try {
        return new Intl.NumberFormat(lang, { style: 'currency', currency }).format(value);
    } catch {
        return `${currency} ${value}`;
    }
};
export const time = (seconds) =>
    seconds ? new Date(seconds * 1000).toLocaleString(lang, { dateStyle: 'short', timeStyle: 'short' }) : '';

export function say(text, error = false) {
    $('message').textContent = text;
    $('message').className = error ? 'error' : '';
}

/// `error.original` is the untranslated answer.
export async function api(path, body) {
    const options = body === undefined ? {} : {
        method: 'POST',
        headers: { 'content-type': 'application/json', 'X-CSRF-TOKEN': document.body.dataset.csrf },
        body: JSON.stringify(body),
    };
    let response;
    try {
        response = await fetch(`/pos/api/${path}`, options);
    } catch {
        throw new Error(t('No connection. Nothing is lost: try again.'));
    }
    if (response.status === 401 || response.status === 419) {
        throw new Error(t('You are signed out. Sign in again in another tab, then try again.'));
    }
    const data = await response.json().catch(() => null);
    if (!response.ok) {
        const message = (data && data.message) || `Error ${response.status}`;
        throw Object.assign(new Error(explain(message)), { original: message });
    }
    return data;
}

/// Runs an action once at a time and shows what went wrong.
export async function run(owner, action) {
    if (owner.dataset.busy) return;
    owner.dataset.busy = '1';
    say('');
    try {
        await action();
    } catch (error) {
        say(error.message, true);
    } finally {
        delete owner.dataset.busy;
    }
}
export const onSubmit = (id, action) => $(id).addEventListener('submit', (event) => {
    event.preventDefault();
    run($(id), action);
});
export const onClick = (id, action) => $(id).addEventListener('click', () => run($(id), action));
export const button = (text, action) => {
    const b = el('button', text, { type: 'button' });
    b.addEventListener('click', () => run(b, action));
    return b;
};
