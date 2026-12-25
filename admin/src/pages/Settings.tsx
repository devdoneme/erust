import { useEffect, useState } from 'react';
import { PageContainer, ProCard, ProForm, ProFormDigit, ProFormSelect, ProFormText, ProFormTextArea } from '@ant-design/pro-components';
import { Alert, App, Select, Spin } from 'antd';
import { useSearchParams } from 'react-router-dom';
import { get, message as text, put } from '../api';

interface Setting { scope: string; scope_id: number; path: string; value: string }
interface Field { path: string; label: string; kind: 'text' | 'area' | 'amount' | 'switch' | 'countries'; hint?: string; everywhere?: boolean; options?: { value: string; label: string }[]; several?: boolean }

const MODES = [{ value: 'after_fail', label: 'Sau vài lần đăng nhập sai' }, { value: 'always', label: 'Luôn luôn' }];

const where = (code: string): Field[] => [
    { path: `payment/${code}/allowspecific`, label: 'Dùng cho', kind: 'text', options: [{ value: '0', label: 'Mọi quốc gia' }, { value: '1', label: 'Chỉ quốc gia đã chọn' }] },
    { path: `payment/${code}/specificcountry`, label: 'Quốc gia đã chọn', kind: 'countries', several: true, hint: 'Theo địa chỉ giao hàng' },
];
/** Magento's settings of an offline payment method. */
const paying = (code: string, title: string, own: Field[]) => ({ title: `Thanh toán: ${title}`, fields: [
    { path: `payment/${code}/active`, label: 'Bật', kind: 'switch' },
    { path: `payment/${code}/title`, label: 'Tên hiện cho khách', kind: 'text' },
    ...own.map((f) => ({ ...f, path: `payment/${code}/${f.path}` })),
    ...where(code),
    { path: `payment/${code}/min_order_total`, label: 'Đơn từ', kind: 'amount', hint: 'Tổng đơn, theo tiền tệ gốc' },
    { path: `payment/${code}/max_order_total`, label: 'Đơn đến', kind: 'amount', hint: 'Tổng đơn, theo tiền tệ gốc' },
    { path: `payment/${code}/sort_order`, label: 'Thứ tự', kind: 'amount', hint: 'Số nhỏ đứng trước' },
] as Field[] });

const GROUPS: { title: string; fields: Field[] }[] = [
    { title: 'Cửa hàng', fields: [
        { path: 'general/store_information/name', label: 'Tên cửa hàng', kind: 'text' },
        { path: 'web/unsecure/base_url', label: 'Địa chỉ web', kind: 'text', hint: 'https://…' },
        { path: 'general/locale/code', label: 'Ngôn ngữ', kind: 'text', hint: 'vi_VN, en_US' },
    ] },
    { title: 'Tiền tệ', fields: [
        { path: 'currency/options/base', label: 'Tiền tệ gốc', kind: 'text', hint: 'Giá và đơn hàng lưu theo tiền này. Đổi khi đã có đơn sẽ làm sai số cũ', everywhere: true },
        { path: 'currency/options/default', label: 'Tiền tệ hiển thị', kind: 'text', hint: 'VND, USD' },
        { path: 'currency/options/allow', label: 'Tiền tệ cho chọn', kind: 'text', hint: 'VND,USD' },
    ] },
    { title: 'Vận chuyển', fields: [
        { path: 'carriers/flatrate/active', label: 'Phí cố định', kind: 'switch' },
        { path: 'carriers/flatrate/price', label: 'Phí cố định mỗi sản phẩm', kind: 'amount' },
        { path: 'carriers/freeshipping/active', label: 'Miễn phí giao', kind: 'switch' },
        { path: 'carriers/freeshipping/free_shipping_subtotal', label: 'Miễn phí từ', kind: 'amount' },
        { path: 'carriers/tablerate/active', label: 'Theo bảng phí', kind: 'switch' },
    ] },
    paying('cashondelivery', 'Thu tiền khi giao (COD)', [{ path: 'instructions', label: 'Hướng dẫn cho khách', kind: 'area' }]),
    paying('banktransfer', 'Chuyển khoản', [{ path: 'instructions', label: 'Hướng dẫn cho khách', kind: 'area', hint: 'Ngân hàng, số tài khoản, tên người nhận, nội dung chuyển khoản' }]),
    paying('checkmo', 'Séc / lệnh chuyển tiền', [
        { path: 'payable_to', label: 'Người nhận séc', kind: 'text' },
        { path: 'mailing_address', label: 'Gửi séc đến', kind: 'area' },
    ]),
    paying('purchaseorder', 'Đơn mua hàng', []),
    { title: 'Thanh toán: đơn 0 đồng', fields: [
        { path: 'payment/free/active', label: 'Cho đặt đơn 0 đồng', kind: 'switch', hint: 'Mặc định bật' },
        { path: 'payment/free/title', label: 'Tên hiện cho khách', kind: 'text' },
        { path: 'payment/free/order_status', label: 'Trạng thái đơn mới', kind: 'text', options: [{ value: 'pending', label: 'Chờ xử lý' }, { value: 'processing', label: 'Đang xử lý, tự lập hóa đơn' }] },
        ...where('free'),
    ] },
    { title: 'Bảo mật', fields: [
        { path: 'admin/security/lockout_failures', label: 'Khóa sau số lần sai mật khẩu', kind: 'amount', hint: 'Mặc định 6. 0 là không khóa', everywhere: true },
        { path: 'admin/security/lockout_threshold', label: 'Khóa trong (phút)', kind: 'amount', hint: 'Mặc định 30', everywhere: true },
        { path: 'oauth/access_token_lifetime/admin', label: 'Phiên đăng nhập admin (giờ)', kind: 'amount', hint: 'Mặc định 4', everywhere: true },
        { path: 'oauth/consumer/enable_integration_as_bearer', label: 'Tích hợp dùng Bearer token', kind: 'switch', hint: 'Cho phép gọi API chỉ bằng access token, không cần chữ ký OAuth. Kém an toàn hơn', everywhere: true },
    ] },
    { title: 'Xác thực 2 lớp và captcha khi vào admin', fields: [
        { path: 'twofactorauth/general/force', label: 'Bắt buộc xác thực 2 lớp', kind: 'switch', hint: 'Ai chưa bật sẽ phải cài ứng dụng ở lần đăng nhập sau', everywhere: true },
        { path: 'admin/captcha/enable', label: 'Captcha', kind: 'switch', hint: 'Mặc định bật', everywhere: true },
        { path: 'admin/captcha/forms', label: 'Hiện ở', kind: 'text', several: true, options: [{ value: 'backend_login', label: 'Đăng nhập' }, { value: 'backend_forgotpassword', label: 'Quên mật khẩu' }], everywhere: true },
        { path: 'admin/captcha/mode', label: 'Khi đăng nhập, hiện', kind: 'text', options: MODES, everywhere: true },
        { path: 'admin/captcha/failed_attempts_login', label: 'Số lần sai của một tài khoản', kind: 'amount', hint: 'Mặc định 3', everywhere: true },
        { path: 'admin/captcha/failed_attempts_ip', label: 'Số lần sai từ một địa chỉ IP', kind: 'amount', hint: 'Mặc định 1000', everywhere: true },
        { path: 'admin/captcha/timeout', label: 'Hình có hiệu lực (phút)', kind: 'amount', hint: 'Mặc định 7', everywhere: true },
    ] },
    { title: 'Captcha cho khách', fields: [
        { path: 'customer/captcha/enable', label: 'Captcha', kind: 'switch', hint: 'Mặc định bật' },
        { path: 'customer/captcha/forms', label: 'Hiện ở', kind: 'text', several: true, options: [
            { value: 'user_login', label: 'Đăng nhập' }, { value: 'user_create', label: 'Đăng ký' },
            { value: 'user_forgotpassword', label: 'Quên mật khẩu' }, { value: 'contact_us', label: 'Liên hệ' },
        ], hint: 'Mặc định: đăng nhập và quên mật khẩu' },
        { path: 'customer/captcha/mode', label: 'Khi đăng nhập, hiện', kind: 'text', options: MODES },
        { path: 'customer/captcha/failed_attempts_login', label: 'Số lần sai của một tài khoản', kind: 'amount', hint: 'Mặc định 3' },
        { path: 'customer/captcha/failed_attempts_ip', label: 'Số lần sai từ một địa chỉ IP', kind: 'amount', hint: 'Mặc định 1000' },
        { path: 'customer/captcha/timeout', label: 'Hình có hiệu lực (phút)', kind: 'amount', hint: 'Mặc định 7' },
    ] },
    { title: 'Email và khác', fields: [
        { path: 'sales_email/invoice/enabled', label: 'Email hóa đơn', kind: 'switch' },
        { path: 'sales_email/shipment/enabled', label: 'Email giao hàng', kind: 'switch' },
        { path: 'sales_email/creditmemo/enabled', label: 'Email hoàn tiền', kind: 'switch' },
        { path: 'checkout/options/enable_agreements', label: 'Bắt đồng ý điều khoản', kind: 'switch' },
        { path: 'sales/gift_options/allow_order', label: 'Lời nhắn quà tặng', kind: 'switch', hint: 'Khách viết lời nhắn ở giỏ hàng' },
        { path: 'sendfriend/email/enabled', label: 'Gửi cho bạn bè', kind: 'switch' },
        { path: 'catalog/price/scope', label: 'Giá riêng theo website', kind: 'switch', everywhere: true },
    ] },
];
type Values = Record<string, string | number | string[] | null | undefined>;

export default function Settings() {
    const { message } = App.useApp();
    const [form] = ProForm.useForm<Values>();
    const [all, setAll] = useState<Setting[]>();
    const [scopes, setScopes] = useState([{ value: 'default:0', label: 'Tất cả cửa hàng' }]);
    // The websites screen opens this one at a website or a store view.
    const [query, setQuery] = useSearchParams();
    const asked = query.get('scope') ?? '';
    const scope = /^(websites|stores):\d+$/.test(asked) ? asked : 'default:0';
    const setScope = (to: string) => setQuery(to === 'default:0' ? {} : { scope: to }, { replace: true });
    const [error, setError] = useState('');
    const [countries, setCountries] = useState<{ value: string; label: string }[]>([]);
    const load = () => get<Setting[]>('rest/config').then(setAll, (e) => setError(text(e)));
    useEffect(() => {
        void load();
        get<{ id: string; full_name_locale?: string; full_name_english?: string }[]>('rest/directory/countries')
            .then((all) => setCountries(all.map((c) => ({ value: c.id, label: c.full_name_locale || c.full_name_english || c.id }))), () => undefined);
        // Needs a right of its own; without it only the shared settings show.
        Promise.all([get<{ id: number; name: string }[]>('rest/store/websites'), get<{ id: number; name: string }[]>('rest/store/storeViews')]).then(([sites, views]) => {
            setScopes((s) => [
                s[0], ...sites.filter((w) => w.id > 0).map((w) => ({ value: `websites:${w.id}`, label: `Website: ${w.name}` })),
                ...views.filter((v) => v.id > 0).map((v) => ({ value: `stores:${v.id}`, label: `Cửa hàng: ${v.name}` })),
            ]);
        }, () => undefined);
    }, []);
    const [kind, id] = scope.split(':');
    const stored = (path: string) => all?.find((s) => s.scope === kind && s.scope_id === Number(id) && s.path === path)?.value;
    const shown = (f: Field) => {
        const value = stored(f.path);
        if (f.several) return value?.split(',').map((v) => v.trim()) ?? [];
        return f.kind === 'amount' && value !== undefined ? Number(value) : value;
    };
    const groups = GROUPS.map((g) => ({ ...g, fields: g.fields.filter((f) => kind === 'default' || !f.everywhere) })).filter((g) => g.fields.length);
    useEffect(() => {
        if (all) form.setFieldsValue(Object.fromEntries(GROUPS.flatMap((g) => g.fields).map((f) => [f.path, shown(f)])));
    }, [all, scope]);

    async function save(values: Values) {
        const changes = groups.flatMap((g) => g.fields)
            // Nothing chosen in a list is an empty text as well.
            .map((f) => ({ f, value: String(values[f.path] ?? '') || null }))
            .filter(({ f, value }) => value !== (stored(f.path) ?? null));
        const failed: string[] = [];
        // One after another: a currency has to be allowed before it is the default.
        for (const { f, value } of changes) {
            try {
                await put('rest/config', { scope: kind, scope_id: Number(id), path: f.path, value });
            } catch (e) {
                failed.push(`${f.label}: ${text(e)}`);
            }
        }
        if (failed.length) message.error({ content: failed.join(' — '), duration: 10 });
        else message.success(changes.length ? 'Đã lưu cấu hình' : 'Không có gì thay đổi');
        if (failed.length < changes.length) await load();
    }

    if (error) return <PageContainer title="Cấu hình"><Alert type="error" title={error} /></PageContainer>;
    if (!all) return <Spin style={{ display: 'block', margin: '80px auto' }} />;
    const unset = kind === 'default' ? 'Mặc định của hệ thống' : 'Theo cấp trên';
    return (
        <PageContainer title="Cấu hình" extra={<Select value={scope} options={scopes} onChange={setScope} style={{ minWidth: 220 }} aria-label="Phạm vi" />}>
            <ProForm<Values> form={form} onFinish={save} submitter={{ searchConfig: { submitText: 'Lưu cấu hình' }, resetButtonProps: false }}>
                {groups.map((g) => (
                    <ProCard key={g.title} title={g.title} style={{ marginBottom: 16 }}>
                        <ProForm.Group>
                            {g.fields.map((f) => {
                                const shared = { name: f.path, label: f.label, tooltip: f.hint, placeholder: unset, width: 'md' as const };
                                if (f.kind === 'amount') return <ProFormDigit key={f.path} {...shared} min={0} />;
                                if (f.kind === 'countries') return <ProFormSelect key={f.path} {...shared} options={countries} mode="multiple" showSearch />;
                                if (f.kind === 'area') return <ProFormTextArea key={f.path} {...shared} fieldProps={{ rows: 3, maxLength: 2000 }} />;
                                if (f.options) return <ProFormSelect key={f.path} {...shared} options={f.options} mode={f.several ? 'multiple' : undefined} />;
                                if (f.kind === 'switch') return <ProFormSelect key={f.path} {...shared} options={[{ value: '1', label: 'Bật' }, { value: '0', label: 'Tắt' }]} />;
                                return <ProFormText key={f.path} {...shared} />;
                            })}
                        </ProForm.Group>
                    </ProCard>
                ))}
            </ProForm>
        </PageContainer>
    );
}
