import { lazy, Suspense } from 'react';
import { ProLayout } from '@ant-design/pro-components';
import {
    ApiOutlined, AppstoreOutlined, BgColorsOutlined, DashboardOutlined, GiftOutlined, InboxOutlined, LogoutOutlined, SafetyOutlined, SettingOutlined, ShopOutlined,
    ShoppingCartOutlined, TagsOutlined, TeamOutlined, UserOutlined, WalletOutlined,
} from '@ant-design/icons';
import { Dropdown, Result, Spin } from 'antd';
import { Link, Route, Routes, useLocation } from 'react-router-dom';
import { ACL, current, may, signOut } from './api';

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
const Settings = lazy(() => import('./pages/Settings'));

const MENU = [
    { path: '/', name: 'Tổng quan', icon: <DashboardOutlined />, needs: [] },
    { path: '/orders', name: 'Đơn hàng', icon: <ShoppingCartOutlined />, needs: [ACL.orders] },
    { path: '/products', name: 'Sản phẩm', icon: <TagsOutlined />, needs: [ACL.products] },
    { path: '/categories', name: 'Danh mục', icon: <AppstoreOutlined />, needs: [ACL.categories] },
    { path: '/stock', name: 'Tồn kho', icon: <InboxOutlined />, needs: [ACL.stock] },
    { path: '/channels', name: 'Kênh bán', icon: <ShopOutlined />, needs: [ACL.channels] },
    { path: '/promotions', name: 'Khuyến mãi', icon: <GiftOutlined />, needs: [ACL.cartRules, ACL.catalogRules] },
    { path: '/customers', name: 'Khách hàng', icon: <TeamOutlined />, needs: [ACL.customers] },
    { path: '/pos', name: 'Bán tại quầy', icon: <WalletOutlined />, needs: [ACL.sell] },
    { path: '/themes', name: 'Giao diện', icon: <BgColorsOutlined />, needs: [ACL.themes] },
    { path: '/access', name: 'Tài khoản và quyền', icon: <SafetyOutlined />, needs: [ACL.users, ACL.roles] },
    { path: '/integrations', name: 'Tích hợp', icon: <ApiOutlined />, needs: [ACL.integrations] },
    { path: '/settings', name: 'Cấu hình', icon: <SettingOutlined />, needs: [ACL.config] },
];

export function Shell() {
    const { pathname } = useLocation();
    const allowed = MENU.filter((m) => m.needs.length === 0 || may(...m.needs));
    // The screen a deeper address such as /products/3 belongs to.
    const screen = MENU.find((m) => m.path !== '/' && (pathname === m.path || pathname.startsWith(`${m.path}/`)));
    const denied = screen && !allowed.includes(screen);
    return (
        <ProLayout
            title={current().store_name}
            logo={<ShopOutlined style={{ fontSize: 22, color: '#1677ff' }} />}
            layout="mix"
            fixSiderbar
            location={{ pathname: screen?.path ?? pathname }}
            route={{ path: '/', routes: allowed.map(({ path, name, icon }) => ({ path, name, icon })) }}
            menuItemRender={(item, dom) => <Link to={item.path ?? '/'}>{dom}</Link>}
            headerTitleRender={(logo, title) => <Link to="/">{logo}{title}</Link>}
            avatarProps={{
                icon: <UserOutlined />,
                size: 'small',
                title: current().username,
                render: (_, dom) => (
                    <Dropdown menu={{ items: [{ key: 'me', icon: <UserOutlined />, label: <Link to="/account">Tài khoản của tôi</Link> }, { key: 'out', icon: <LogoutOutlined />, label: 'Đăng xuất', onClick: signOut }] }}>{dom}</Dropdown>
                ),
            }}
        >
            {denied ? <Result status="403" title="Không có quyền" subTitle="Tài khoản của bạn không được mở trang này." /> : (
                <Suspense fallback={<Spin style={{ display: 'block', margin: '80px auto' }} />}>
                    <Routes>
                        <Route path="/" element={<Dashboard />} />
                        <Route path="/orders" element={<Orders />} />
                        <Route path="/orders/:id" element={<Order />} />
                        <Route path="/products" element={<Products />} />
                        <Route path="/products/:id" element={<Product key={pathname} />} />
                        <Route path="/categories" element={<Categories />} />
                        <Route path="/stock" element={<Stock />} />
                        <Route path="/channels" element={<Channels />} />
                        <Route path="/promotions" element={<Promotions />} />
                        <Route path="/customers" element={<Customers />} />
                        <Route path="/pos" element={<Pos />} />
                        <Route path="/themes" element={<Themes />} />
                        <Route path="/themes/:name" element={<Theme key={pathname} />} />
                        <Route path="/access" element={<Access />} />
                        <Route path="/integrations" element={<Integrations />} />
                        <Route path="/account" element={<Account />} />
                        <Route path="/settings" element={<Settings />} />
                        <Route path="*" element={<Result status="404" title="Không tìm thấy trang" />} />
                    </Routes>
                </Suspense>
            )}
        </ProLayout>
    );
}
