import { lazy, Suspense, useEffect, useState, type ComponentProps, type ReactNode } from 'react';
import { ProLayout } from '@ant-design/pro-components';
import {
    BarChartOutlined, BellOutlined, BgColorsOutlined, DashboardOutlined, LogoutOutlined, NotificationOutlined, ShopOutlined, ShoppingCartOutlined, TagsOutlined, TeamOutlined,
    ToolOutlined, UserOutlined,
} from '@ant-design/icons';
import { Badge, Dropdown, FloatButton, Result, Spin } from 'antd';
import { Link, Navigate, Route, Routes, useLocation } from 'react-router-dom';
import { ACL, current, get, may, signOut } from './api';
import { useLayout } from './layout';

const Dashboard = lazy(() => import('./pages/Dashboard'));
const Orders = lazy(() => import('./pages/Orders'));
const Order = lazy(() => import('./pages/Order'));
const Products = lazy(() => import('./pages/Products'));
const Product = lazy(() => import('./pages/Product'));
const Categories = lazy(() => import('./pages/Categories'));
const Stock = lazy(() => import('./pages/Stock'));
const Channels = lazy(() => import('./pages/Channels'));
const Promotions = lazy(() => import('./pages/Promotions'));
const Customers = lazy(() => import('./pages/Customers'));
const Pos = lazy(() => import('./pages/Pos'));
const Themes = lazy(() => import('./pages/Themes'));
const Theme = lazy(() => import('./pages/Theme'));
const Access = lazy(() => import('./pages/Access'));
const Integrations = lazy(() => import('./pages/Integrations'));
const Account = lazy(() => import('./pages/Account'));
const Documents = lazy(() => import('./pages/Documents'));
const Groups = lazy(() => import('./pages/Groups'));
const Subscribers = lazy(() => import('./pages/Inbox').then((m) => ({ default: m.Subscribers })));
const Messages = lazy(() => import('./pages/Inbox').then((m) => ({ default: m.Messages })));
const Agreements = lazy(() => import('./pages/Agreements'));
const TableRates = lazy(() => import('./pages/TableRates'));
const Reviews = lazy(() => import('./pages/Reviews'));
const Texts = lazy(() => import('./pages/Texts'));
const Rewrites = lazy(() => import('./pages/Rewrites'));
const Rates = lazy(() => import('./pages/Rates'));
const Websites = lazy(() => import('./pages/Websites'));
const Settings = lazy(() => import('./pages/Settings'));
const Import = lazy(() => import('./pages/system/Exchange').then((m) => ({ default: m.Import })));
const Export = lazy(() => import('./pages/system/Exchange').then((m) => ({ default: m.Export })));
const TaxRates = lazy(() => import('./pages/system/TaxRates'));
const Operations = lazy(() => import('./pages/system/Operations'));
const Schedules = lazy(() => import('./pages/system/Schedules'));
const Caches = lazy(() => import('./pages/system/Tools').then((m) => ({ default: m.Caches })));
const Indexes = lazy(() => import('./pages/system/Tools').then((m) => ({ default: m.Indexes })));
const SalesReport = lazy(() => import('./pages/Report'));
const Report = lazy(() => import('./pages/system/Report'));
const ActionLog = lazy(() => import('./pages/system/ActionLog').then((m) => ({ default: m.ActionLog })));
const Archives = lazy(() => import('./pages/system/ActionLog').then((m) => ({ default: m.Archives })));
const EventList = lazy(() => import('./pages/system/Events').then((m) => ({ default: m.EventList })));
const EventStatus = lazy(() => import('./pages/system/Events').then((m) => ({ default: m.EventStatus })));
const EventProviders = lazy(() => import('./pages/system/Events').then((m) => ({ default: m.EventProviders })));
const Webhooks = lazy(() => import('./pages/system/Events').then((m) => ({ default: m.Webhooks })));
const Notices = lazy(() => import('./pages/system/Other').then((m) => ({ default: m.Notices })));
const Variables = lazy(() => import('./pages/system/Other').then((m) => ({ default: m.Variables })));
const Synonyms = lazy(() => import('./pages/system/Other').then((m) => ({ default: m.Synonyms })));

interface Screen { path: string; name: string; needs: string[]; page: ReactNode; icon?: ReactNode }
interface Group { path: string; name: string; icon?: ReactNode; routes: (Group | Screen)[] }

const report = (group: string, name: ComponentProps<typeof SalesReport>['name'], title: string, needs = ACL.reports): Screen =>
    ({ path: `/reports/${group}/${name}`, name: title, needs: [needs], page: <SalesReport key={name} name={name} /> });

/** The menu, in the groups Magento has. */
const MENU: (Group | Screen)[] = [
    { path: '/', name: 'Tổng quan', icon: <DashboardOutlined />, needs: [], page: <Dashboard /> },
    { path: '/sales', name: 'Bán hàng', icon: <ShoppingCartOutlined />, routes: [
        { path: '/sales/orders', name: 'Đơn hàng', needs: [ACL.orders], page: <Orders /> },
        { path: '/sales/invoices', name: 'Hóa đơn', needs: [ACL.invoices], page: <Documents key="invoices" kind="invoices" /> },
        { path: '/sales/shipments', name: 'Giao hàng', needs: [ACL.shipments], page: <Documents key="shipments" kind="shipments" /> },
        { path: '/sales/creditmemos', name: 'Hoàn tiền', needs: [ACL.creditmemos], page: <Documents key="creditmemos" kind="creditmemos" /> },
        { path: '/sales/pos', name: 'Bán tại quầy', needs: [ACL.sell], page: <Pos /> },
        { path: '/sales/channels', name: 'Kênh bán', needs: [ACL.channels], page: <Channels /> },
    ] },
    { path: '/catalog', name: 'Hàng hóa', icon: <TagsOutlined />, routes: [
        { path: '/catalog/products', name: 'Sản phẩm', needs: [ACL.products], page: <Products /> },
        { path: '/catalog/categories', name: 'Danh mục', needs: [ACL.categories], page: <Categories /> },
        { path: '/catalog/stock', name: 'Tồn kho', needs: [ACL.stock], page: <Stock /> },
    ] },
    { path: '/customers', name: 'Khách hàng', icon: <TeamOutlined />, routes: [
        { path: '/customers/all', name: 'Tất cả khách hàng', needs: [ACL.customers], page: <Customers /> },
        { path: '/customers/groups', name: 'Nhóm khách hàng', needs: [ACL.groups], page: <Groups /> },
        { path: '/customers/messages', name: 'Tin nhắn liên hệ', needs: [ACL.messages], page: <Messages /> },
    ] },
    { path: '/marketing', name: 'Tiếp thị', icon: <NotificationOutlined />, routes: [
        { path: '/marketing/promotions', name: 'Khuyến mãi', needs: [ACL.cartRules, ACL.catalogRules], page: <Promotions /> },
        { path: '/marketing/reviews', name: 'Đánh giá', needs: [ACL.reviews], page: <Reviews /> },
        { path: '/marketing/subscribers', name: 'Người nhận tin', needs: [ACL.subscribers], page: <Subscribers /> },
        { path: '/marketing/rewrites', name: 'Chuyển hướng địa chỉ', needs: [ACL.rewrites], page: <Rewrites /> },
        { path: '/marketing/synonyms', name: 'Từ đồng nghĩa', needs: [ACL.synonyms], page: <Synonyms /> },
    ] },
    { path: '/content', name: 'Nội dung', icon: <BgColorsOutlined />, routes: [
        { path: '/content/pages', name: 'Trang', needs: [ACL.pages], page: <Texts key="pages" kind="pages" /> },
        { path: '/content/blocks', name: 'Khối nội dung', needs: [ACL.blocks], page: <Texts key="blocks" kind="blocks" /> },
        { path: '/content/themes', name: 'Giao diện', needs: [ACL.themes], page: <Themes /> },
    ] },
    { path: '/reports', name: 'Báo cáo', icon: <BarChartOutlined />, routes: [
        { path: '/reports/sales', name: 'Bán hàng', routes: [
            report('sales', 'orders', 'Đơn hàng'),
            report('sales', 'tax', 'Thuế'),
            report('sales', 'invoiced', 'Hóa đơn'),
            report('sales', 'shipping', 'Vận chuyển'),
            report('sales', 'refunds', 'Hoàn tiền'),
            report('sales', 'coupons', 'Mã giảm giá'),
        ] },
        { path: '/reports/products', name: 'Sản phẩm', routes: [
            report('products', 'bestsellers', 'Bán chạy'),
            report('products', 'low-stock', 'Sắp hết hàng', ACL.lowStock),
            report('products', 'downloads', 'Lượt tải'),
        ] },
        { path: '/reports/customers', name: 'Khách hàng', routes: [
            report('customers', 'customers', 'Theo khách hàng'),
            report('customers', 'new-customers', 'Khách mới'),
        ] },
        { path: '/reports/marketing', name: 'Tiếp thị', routes: [
            report('marketing', 'abandoned-carts', 'Giỏ hàng bỏ dở'),
            report('marketing', 'cart-products', 'Sản phẩm trong giỏ'),
            report('marketing', 'subscribers', 'Người nhận tin mới'),
        ] },
        { path: '/reports/reviews', name: 'Đánh giá', routes: [
            report('reviews', 'reviews-products', 'Theo sản phẩm'),
            report('reviews', 'reviews-customers', 'Theo khách'),
        ] },
    ] },
    { path: '/stores', name: 'Cửa hàng', icon: <ShopOutlined />, routes: [
        { path: '/stores/websites', name: 'Website và cửa hàng', needs: [ACL.stores], page: <Websites /> },
        { path: '/stores/settings', name: 'Cấu hình', needs: [ACL.config], page: <Settings /> },
        { path: '/stores/tax-rates', name: 'Thuế suất', needs: [ACL.tax], page: <TaxRates /> },
        { path: '/stores/table-rates', name: 'Bảng phí vận chuyển', needs: [ACL.tableRates], page: <TableRates /> },
        { path: '/stores/agreements', name: 'Điều khoản mua hàng', needs: [ACL.agreements], page: <Agreements /> },
        { path: '/stores/rates', name: 'Tỷ giá', needs: [ACL.rates], page: <Rates /> },
    ] },
    { path: '/system', name: 'Hệ thống', icon: <ToolOutlined />, routes: [
        { path: '/system/data', name: 'Truyền dữ liệu', routes: [
            { path: '/system/data/import', name: 'Nhập', needs: [ACL.import], page: <Import /> },
            { path: '/system/data/export', name: 'Xuất', needs: [ACL.export], page: <Export /> },
            { path: '/system/data/tax-rates', name: 'Nhập/xuất thuế suất', needs: [ACL.tax], page: <TaxRates /> },
            { path: '/system/data/history', name: 'Lịch sử nhập', needs: [ACL.history, ACL.import, ACL.bulk], page: <Operations key="history" imports /> },
            { path: '/system/data/schedules', name: 'Nhập/xuất theo lịch', needs: [ACL.import, ACL.export], page: <Schedules /> },
        ] },
        { path: '/system/extensions', name: 'Mở rộng', routes: [
            { path: '/system/extensions/integrations', name: 'Tích hợp', needs: [ACL.integrations], page: <Integrations /> },
        ] },
        { path: '/system/tools', name: 'Công cụ', routes: [
            { path: '/system/tools/cache', name: 'Bộ nhớ đệm', needs: [ACL.cache], page: <Caches /> },
            { path: '/system/tools/indexes', name: 'Chỉ mục', needs: [ACL.index], page: <Indexes /> },
        ] },
        { path: '/system/support', name: 'Hỗ trợ', routes: [
            { path: '/system/support/report', name: 'Báo cáo hệ thống', needs: [ACL.report], page: <Report /> },
        ] },
        { path: '/system/permissions', name: 'Phân quyền', routes: [
            { path: '/system/permissions/users', name: 'Tất cả tài khoản', needs: [ACL.users], page: <Access key="users" show="users" /> },
            { path: '/system/permissions/locked', name: 'Tài khoản bị khóa', needs: [ACL.users], page: <Access key="locked" show="locked" /> },
            { path: '/system/permissions/roles', name: 'Vai trò', needs: [ACL.roles], page: <Access key="roles" show="roles" /> },
        ] },
        { path: '/system/logs', name: 'Nhật ký', routes: [
            { path: '/system/logs/actions', name: 'Thao tác', needs: [ACL.actionLog], page: <ActionLog /> },
            { path: '/system/logs/archive', name: 'Lưu trữ', needs: [ACL.actionLog], page: <Archives /> },
            { path: '/system/logs/bulk', name: 'Tác vụ hàng loạt', needs: [ACL.bulk], page: <Operations key="bulk" /> },
        ] },
        { path: '/system/other', name: 'Thiết lập khác', routes: [
            { path: '/system/other/notices', name: 'Thông báo', needs: [ACL.notices], page: <Notices /> },
            { path: '/system/other/variables', name: 'Biến tùy chỉnh', needs: [ACL.variables], page: <Variables /> },
        ] },
        { path: '/system/events', name: 'Sự kiện', routes: [
            { path: '/system/events/list', name: 'Danh sách', needs: [ACL.events], page: <EventList /> },
            { path: '/system/events/status', name: 'Tình trạng', needs: [ACL.events], page: <EventStatus /> },
            { path: '/system/events/providers', name: 'Nguồn sự kiện', needs: [ACL.events], page: <EventProviders /> },
        ] },
        { path: '/system/webhooks', name: 'Webhook', routes: [
            { path: '/system/webhooks/log', name: 'Nhật ký webhook', needs: [ACL.events], page: <Webhooks /> },
        ] },
    ] },
];

/** Where screens were before they were in groups: bookmarks still work. */
const MOVED: Record<string, string> = {
    orders: '/sales/orders', pos: '/sales/pos', channels: '/sales/channels', products: '/catalog/products', categories: '/catalog/categories', stock: '/catalog/stock',
    promotions: '/marketing/promotions', themes: '/content/themes', settings: '/stores/settings',
};

const screens = (list: (Group | Screen)[]): Screen[] => list.flatMap((m) => ('routes' in m ? screens(m.routes) : [m]));
const SCREENS = screens(MENU);
const open = (s: Screen) => s.needs.length === 0 || may(...s.needs);

type Line = { path: string; name: string; icon?: ReactNode; routes?: Line[] };
/** What this account may see, without groups that would be empty. */
const visible = (list: (Group | Screen)[]): Line[] => list.flatMap((m): Line[] => {
    if (!('routes' in m)) return open(m) ? [{ path: m.path, name: m.name, icon: m.icon }] : [];
    const routes = visible(m.routes);
    return routes.length ? [{ path: m.path, name: m.name, icon: m.icon, routes }] : [];
});

function Missing() {
    const { pathname, search } = useLocation();
    const [, first, ...rest] = pathname.split('/');
    if (MOVED[first]) return <Navigate to={[MOVED[first], ...rest].join('/') + search} replace />;
    return <Result status="404" title="Không tìm thấy trang" />;
}

function Bell() {
    const { pathname } = useLocation();
    const [unread, setUnread] = useState(0);
    useEffect(() => {
        const load = () => { get<{ unread: number }>('v1/admin/system/notices', { size: 1 }).then((n) => setUnread(n.unread), () => undefined); };
        load();
        window.addEventListener('erust:notices', load);
        return () => window.removeEventListener('erust:notices', load);
    }, [pathname]);
    return <Link to="/system/other/notices" aria-label={`Thông báo, ${unread} chưa đọc`}><Badge count={unread} size="small"><BellOutlined style={{ fontSize: 16 }} /></Badge></Link>;
}

export function Shell() {
    const { pathname } = useLocation();
    const [look] = useLayout();
    // The screen a deeper address such as /catalog/products/3 belongs to.
    const screen = SCREENS.find((m) => m.path !== '/' && (pathname === m.path || pathname.startsWith(`${m.path}/`)));
    const denied = screen && !open(screen);
    // The account's own menu is in the header, or in the menu where there is no header.
    const stranded = look.layout === 'side' ? !look.menu : !look.header;
    return (
        <>
            <ProLayout
                title={current().store_name}
                logo={<ShopOutlined style={{ fontSize: 22, color: look.colorPrimary }} />}
                siderWidth={256} navTheme={look.navTheme} colorPrimary={look.colorPrimary} layout={look.layout} siderMenuType={look.siderMenuType} contentWidth={look.layout === 'top' ? look.contentWidth : 'Fluid'}
                fixedHeader={look.fixedHeader} fixSiderbar={look.fixSiderbar} splitMenus={look.layout === 'mix' && look.splitMenus}
                {...(!look.header && { headerRender: false })} {...(!look.menu && { menuRender: false })} {...(!look.menuHeader && { menuHeaderRender: false })}
                footerRender={look.footer ? () => <div style={{ textAlign: 'center', padding: '16px 0', opacity: 0.55 }}>{current().store_name} · erust</div> : false}
                location={{ pathname: screen?.path ?? pathname }}
                route={{ path: '/', routes: visible(MENU) }}
                menuItemRender={(item, dom) => <Link to={item.path ?? '/'}>{dom}</Link>}
                headerTitleRender={(logo, title) => <Link to="/">{logo}{look.menuHeader && title}</Link>}
                actionsRender={() => (may(ACL.notices) ? [<Bell key="bell" />] : [])}
                avatarProps={{
                    icon: <UserOutlined />,
                    size: 'small',
                    title: current().username,
                    render: (_, dom) => (
                        <Dropdown menu={{ items: [
                            { key: 'me', icon: <UserOutlined />, label: <Link to="/account">Tài khoản của tôi</Link> },
                            { key: 'look', icon: <BgColorsOutlined />, label: <Link to="/account?tab=layout">Thiết lập giao diện</Link> },
                            { key: 'out', icon: <LogoutOutlined />, label: 'Đăng xuất', onClick: signOut },
                        ] }}>{dom}</Dropdown>
                    ),
                }}
            >
                {denied ? <Result status="403" title="Không có quyền" subTitle="Tài khoản của bạn không được mở trang này." /> : (
                    <Suspense fallback={<Spin style={{ display: 'block', margin: '80px auto' }} />}>
                        <Routes>
                            {SCREENS.map((s) => <Route key={s.path} path={s.path} element={s.page} />)}
                            <Route path="/sales/orders/:id" element={<Order />} />
                            <Route path="/catalog/products/:id" element={<Product key={pathname} />} />
                            <Route path="/content/themes/:name" element={<Theme key={pathname} />} />
                            <Route path="/customers" element={<Navigate to="/customers/all" replace />} />
                            <Route path="/account" element={<Account />} />
                            <Route path="*" element={<Missing />} />
                        </Routes>
                    </Suspense>
                )}
            </ProLayout>
            {stranded && <Link to="/account?tab=layout" aria-label="Thiết lập giao diện"><FloatButton icon={<UserOutlined />} tooltip="Tài khoản và giao diện" /></Link>}
        </>
    );
}
