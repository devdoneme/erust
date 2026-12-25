import dayjs from 'dayjs';

import type { Layout } from './layout';

export interface Session {
    username: string;
    resources: string[];
    csrf: string;
    base_currency: string;
    store_name: string;
    layout: Layout;
}

let session: Session;

export const current = () => session;
export const may = (...resources: string[]) =>
    session.resources.includes('Magento_Backend::all') || resources.some((r) => session.resources.includes(r));

function toLogin(): never {
    window.location.assign('/admin/login');
    throw new Error('Phiên đăng nhập đã hết hạn.');
}

type Query = Record<string, unknown>;

async function send<T>(method: string, path: string, body?: unknown, query?: Query, type = 'application/json'): Promise<T> {
    const search = new URLSearchParams();
    for (const [key, value] of Object.entries(query ?? {})) {
        if (value !== undefined && value !== null && value !== '') search.set(key, String(value));
    }
    const response = await fetch(`/admin/api/${path}${search.size ? `?${search}` : ''}`, {
        method,
        headers: { 'content-type': type, 'X-CSRF-TOKEN': session?.csrf ?? '' },
        body: body === undefined ? undefined : type === 'application/json' ? JSON.stringify(body) : body as BodyInit,
    });
    if (response.status === 401 || response.status === 419) toLogin();
    const text = await response.text();
    let found: unknown = null;
    try {
        found = text ? JSON.parse(text) : null;
    } catch {
        // An error page instead of JSON; the status says enough.
    }
    if (!response.ok) {
        if (response.status === 403) throw new Error('Tài khoản của bạn không có quyền làm việc này.');
        throw new Error((found as { message?: string } | null)?.message ?? `Máy chủ báo lỗi ${response.status}.`);
    }
    return found as T;
}

export const get = <T>(path: string, query?: Query) => send<T>('GET', path, undefined, query);
export const post = <T>(path: string, body: unknown = {}) => send<T>('POST', path, body);
export const put = <T>(path: string, body: unknown = {}) => send<T>('PUT', path, body);
export const del = <T>(path: string, body?: unknown) => send<T>('DELETE', path, body);

/** A file as it is. */
export const putFile = <T>(method: string, path: string, file: Blob, query?: Query) => send<T>(method, path, file, query, 'application/octet-stream');

/** A CSV file as it is. */
export const upload = <T>(path: string, query: Query, csv: string) => send<T>('POST', path, csv, query, 'text/csv');

export async function start(): Promise<Session> {
    session = await get<Session>('session');
    return session;
}

export async function signOut() {
    await post('logout');
    window.location.assign('/admin/login');
}

export const money = (value: number, currency = session.base_currency) =>
    new Intl.NumberFormat('vi-VN', { style: 'currency', currency }).format(value);
export const time = (seconds?: number | null) => (seconds ? dayjs.unix(seconds).format('DD/MM/YYYY HH:mm') : '—');
export const message = (error: unknown) => (error instanceof Error ? error.message : String(error));

type Labels = Record<string, { text: string; status: 'Default' | 'Processing' | 'Success' | 'Warning' | 'Error' }>;

export const ORDER_STATUS: Labels = {
    pending: { text: 'Chờ xử lý', status: 'Warning' },
    processing: { text: 'Đang xử lý', status: 'Processing' },
    complete: { text: 'Hoàn tất', status: 'Success' },
    holded: { text: 'Tạm giữ', status: 'Default' },
    canceled: { text: 'Đã hủy', status: 'Error' },
    closed: { text: 'Đã hoàn tiền', status: 'Default' },
};
export const PRODUCT_STATUS: Labels = {
    active: { text: 'Đang bán', status: 'Success' },
    draft: { text: 'Nháp', status: 'Default' },
    archived: { text: 'Lưu trữ', status: 'Warning' },
};
export const CHANNELS: Record<string, string> = { shopee: 'Shopee', tiktok: 'TikTok Shop', lazada: 'Lazada', web: 'Web', pos: 'POS' };
export const PAYMENTS: Record<string, string> = {
    checkmo: 'Séc / lệnh chuyển tiền', banktransfer: 'Chuyển khoản', cashondelivery: 'Thu tiền khi giao', purchaseorder: 'Đơn mua hàng',
    free: 'Không cần thanh toán',
};
export const SHIPPING: Record<string, string> = {
    flatrate_flatrate: 'Phí cố định', freeshipping_freeshipping: 'Miễn phí', tablerate_bestway: 'Theo bảng phí',
};

/** What Magento calls resources, by the screens that need them. */
export const ACL = {
    orders: 'Magento_Sales::actions_view',
    products: 'Magento_Catalog::products',
    categories: 'Magento_Catalog::categories',
    stock: 'Erust_Pos::stock',
    channels: 'Erust_Channels::channels',
    catalogRules: 'Magento_CatalogRule::promo_catalog',
    cartRules: 'Magento_SalesRule::quote',
    customers: 'Magento_Customer::manage',
    groups: 'Magento_Customer::group',
    sell: 'Erust_Pos::sell',
    tills: 'Erust_Pos::manage',
    config: 'Magento_Config::config',
    themes: 'Magento_Theme::theme',
    users: 'Magento_User::acl_users',
    roles: 'Magento_User::acl_roles',
    integrations: 'Magento_Integration::integrations',
    reports: 'Magento_Reports::report',
    import: 'Magento_ImportExport::import',
    export: 'Magento_ImportExport::export',
    history: 'Magento_ImportExport::history',
    tax: 'Magento_Tax::manage_tax',
    cache: 'Magento_Backend::cache',
    index: 'Magento_Indexer::index',
    bulk: 'Magento_AsynchronousOperations::system_magento_logging_bulk_operations',
    notices: 'Magento_AdminNotification::show_list',
    variables: 'Magento_Variable::variable',
    invoices: 'Magento_Sales::sales_invoice',
    shipments: 'Magento_Sales::shipment',
    creditmemos: 'Magento_Sales::sales_creditmemo',
    subscribers: 'Magento_Newsletter::subscriber',
    messages: 'Magento_Contact::contact',
    agreements: 'Magento_CheckoutAgreements::checkoutagreement',
    tableRates: 'Magento_Shipping::config_shipping',
    reviews: 'Magento_Review::reviews_all',
    rewrites: 'Magento_UrlRewrite::urlrewrite',
    pages: 'Magento_Cms::page',
    blocks: 'Magento_Cms::block',
    stores: 'Magento_Backend::store',
    rates: 'Magento_CurrencySymbol::currency_rates',
    synonyms: 'Magento_Search::synonyms',
    actionLog: 'Erust_System::action_log',
    events: 'Erust_System::events',
    report: 'Erust_System::report',
    lowStock: 'Magento_CatalogInventory::cataloginventory',
};
