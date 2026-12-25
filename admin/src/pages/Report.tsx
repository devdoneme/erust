import { type ReactNode, useEffect, useMemo, useState } from 'react';
import { PageContainer, ProCard, StatisticCard } from '@ant-design/pro-components';
import { Alert, Button, DatePicker, Empty, InputNumber, Segmented, Space, Table, Typography } from 'antd';
import dayjs, { type Dayjs } from 'dayjs';
import utc from 'dayjs/plugin/utc';
import { current, get, message as text, money, SHIPPING } from '../api';
import { Bars } from '../Bars';

dayjs.extend(utc);

type Unit = 'day' | 'month' | 'year';
type Row = Record<string, string | number | null>;
type Show = 'money' | 'number' | 'text' | 'period' | 'method' | 'moment' | 'yesno' | 'rating';
/** A column's key, title and look; `sum` adds it up below the table and above it. */
type Column = [key: string, title: string, show: Show, sum?: 'sum'];
interface About { title: string; note?: string; by?: 'period' | 'dates' | 'qty'; chart?: string; columns: Column[] }

const PERIOD: Column = ['period', 'Kỳ', 'period'];
const PRODUCT: Column[] = [['name', 'Sản phẩm', 'text'], ['sku', 'SKU', 'text']];
const PEOPLE: Column[] = [['name', 'Khách', 'text'], ['email', 'Email', 'text']];
const PLACED = 'Theo ngày đặt, không tính đơn đã hủy.';

export const REPORTS = {
    orders: { title: 'Đơn hàng', note: `${PLACED} Tiền hoàn ghi riêng, không trừ vào tổng.`, by: 'period', chart: 'total', columns: [
        PERIOD, ['orders', 'Số đơn', 'number', 'sum'], ['qty', 'Sản phẩm', 'number', 'sum'], ['subtotal', 'Tạm tính', 'money', 'sum'], ['discount', 'Giảm giá', 'money', 'sum'],
        ['tax', 'Thuế', 'money', 'sum'], ['shipping', 'Phí giao', 'money', 'sum'], ['total', 'Tổng', 'money', 'sum'], ['refunded', 'Đã hoàn', 'money', 'sum'],
    ] },
    tax: { title: 'Thuế', note: `${PLACED} Chỉ gồm đơn có thuế.`, by: 'period', chart: 'tax', columns: [
        PERIOD, ['orders', 'Số đơn', 'number', 'sum'], ['goods', 'Tiền hàng sau giảm', 'money', 'sum'], ['tax', 'Thuế', 'money', 'sum'],
    ] },
    invoiced: { title: 'Hóa đơn', note: 'Theo ngày xuất hóa đơn.', by: 'period', chart: 'total', columns: [
        PERIOD, ['invoices', 'Số hóa đơn', 'number', 'sum'], ['subtotal', 'Tạm tính', 'money', 'sum'], ['discount', 'Giảm giá', 'money', 'sum'], ['tax', 'Thuế', 'money', 'sum'],
        ['shipping', 'Phí giao', 'money', 'sum'], ['total', 'Tổng', 'money', 'sum'],
    ] },
    shipping: { title: 'Vận chuyển', note: PLACED, by: 'period', columns: [
        PERIOD, ['method', 'Cách giao', 'method'], ['orders', 'Số đơn', 'number', 'sum'], ['shipping', 'Phí giao', 'money', 'sum'],
    ] },
    refunds: { title: 'Hoàn tiền', note: 'Theo ngày hoàn.', by: 'period', chart: 'total', columns: [
        PERIOD, ['refunds', 'Số phiếu', 'number', 'sum'], ['subtotal', 'Tiền hàng', 'money', 'sum'], ['shipping', 'Phí giao', 'money', 'sum'], ['adjustment', 'Điều chỉnh', 'money', 'sum'], ['total', 'Tổng hoàn', 'money', 'sum'],
    ] },
    coupons: { title: 'Mã giảm giá', note: PLACED, by: 'dates', columns: [
        ['coupon', 'Mã', 'text'], ['orders', 'Số đơn', 'number', 'sum'], ['subtotal', 'Tạm tính', 'money', 'sum'], ['discount', 'Giảm giá', 'money', 'sum'], ['total', 'Tổng', 'money', 'sum'],
    ] },
    bestsellers: { title: 'Bán chạy', note: `${PLACED} Tiền hàng chưa trừ giảm giá.`, by: 'dates', columns: [
        ...PRODUCT, ['qty', 'Đã bán', 'number', 'sum'], ['refunded', 'Đã hoàn', 'number', 'sum'], ['total', 'Tiền hàng', 'money', 'sum'],
    ] },
    'low-stock': { title: 'Sắp hết hàng', note: 'Số bán online được, đã trừ hàng đang giữ.', by: 'qty', columns: [...PRODUCT, ['qty', 'Còn', 'number']] },
    downloads: { title: 'Lượt tải', note: `Sản phẩm tải về. ${PLACED}`, by: 'dates', columns: [
        ...PRODUCT, ['link', 'File', 'text'], ['purchases', 'Lượt mua', 'number', 'sum'], ['downloads', 'Lượt tải', 'number', 'sum'],
    ] },
    customers: { title: 'Theo khách hàng', note: `${PLACED} Khách vãng lai gộp theo email.`, by: 'dates', columns: [
        ...PEOPLE, ['registered', 'Có tài khoản', 'yesno'], ['orders', 'Số đơn', 'number', 'sum'], ['average', 'Trung bình đơn', 'money'], ['total', 'Tổng mua', 'money', 'sum'],
    ] },
    'new-customers': { title: 'Khách mới', note: 'Tài khoản tạo trước khi có báo cáo này không có ngày nên không được tính.', by: 'period', chart: 'customers', columns: [PERIOD, ['customers', 'Tài khoản mới', 'number', 'sum']] },
    'abandoned-carts': { title: 'Giỏ hàng bỏ dở', note: 'Giỏ chưa đặt hàng của khách đã cho email, tính theo giá hiện tại. Giỏ để lâu sẽ tự bị dọn.', by: 'dates', columns: [
        ['updated_at', 'Lần cuối sửa', 'moment'], ...PEOPLE, ['products', 'Mặt hàng', 'number'], ['qty', 'Số lượng', 'number', 'sum'], ['coupon', 'Mã giảm giá', 'text'], ['subtotal', 'Tạm tính', 'money', 'sum'],
    ] },
    'cart-products': { title: 'Sản phẩm trong giỏ', note: 'Các giỏ chưa đặt hàng, kể cả của khách chưa cho email.', by: 'dates', columns: [
        ...PRODUCT, ['price', 'Giá', 'money'], ['carts', 'Số giỏ', 'number'], ['qty', 'Số lượng', 'number', 'sum'],
    ] },
    subscribers: { title: 'Người nhận tin mới', note: 'Chỉ gồm người vẫn đang nhận tin.', by: 'period', chart: 'subscribers', columns: [PERIOD, ['subscribers', 'Đăng ký', 'number', 'sum']] },
    'reviews-products': { title: 'Đánh giá theo sản phẩm', columns: [
        ...PRODUCT, ['reviews', 'Đánh giá', 'number', 'sum'], ['approved', 'Đã duyệt', 'number', 'sum'], ['pending', 'Chờ duyệt', 'number', 'sum'], ['rating', 'Điểm trung bình', 'rating'],
    ] },
    'reviews-customers': { title: 'Đánh giá theo khách', columns: [...PEOPLE, ['reviews', 'Đánh giá', 'number', 'sum'], ['approved', 'Đã duyệt', 'number', 'sum'], ['rating', 'Điểm trung bình', 'rating']] },
} satisfies Record<string, About>;

const FORMATS: Record<Unit, string> = { day: 'YYYY-MM-DD', month: 'YYYY-MM', year: 'YYYY' };
const LABELS: Record<Unit, string> = { day: 'DD/MM/YYYY', month: 'MM/YYYY', year: 'YYYY' };
const MOST_BARS = 120;
const count = new Intl.NumberFormat('vi-VN');

function shown(value: string | number | null, show: Show, currency: string): ReactNode {
    if (value === null || value === '') return '—';
    switch (show) {
        case 'money': return money(Number(value), currency);
        case 'number': return count.format(Number(value));
        case 'rating': return `${Number(value).toLocaleString('vi-VN')} / 5`;
        case 'yesno': return value ? 'Có' : 'Không';
        case 'method': return SHIPPING[value] ?? value;
        case 'moment': return dayjs.utc(value).local().format('DD/MM/YYYY HH:mm');
        case 'period': {
            const parts = String(value).split('-').reverse();
            return parts.join('/');
        }
        default: return value;
    }
}

export default function Report({ name }: { name: keyof typeof REPORTS }) {
    const about: About = REPORTS[name];
    const base = current().base_currency;
    const today = dayjs.utc().startOf('day');
    const [range, setRange] = useState<[Dayjs, Dayjs]>([today.subtract(29, 'day'), today]);
    const [unit, setUnit] = useState<Unit>('day');
    const [qty, setQty] = useState(5);
    const [found, setFound] = useState<{ rows: Row[]; unit: Unit; from: Dayjs; to: Dayjs }>();
    const [error, setError] = useState('');
    const [loading, setLoading] = useState(true);
    const query = { from: range[0].format('YYYY-MM-DD'), to: range[1].format('YYYY-MM-DD'), by: about.by === 'period' ? unit : 'day', qty: about.by === 'qty' ? qty : 0 };
    const asked = new URLSearchParams(Object.entries(query).map(([k, v]) => [k, String(v)])).toString();
    useEffect(() => {
        // An earlier question may be answered later.
        let wanted = true;
        setLoading(true);
        get<{ items: Row[] }>(`v1/admin/reports/${name}?${asked}`).then(({ items }) => {
            if (!wanted) return;
            setFound({ rows: items, unit, from: range[0], to: range[1] });
            setError('');
        }, (e) => { if (wanted) setError(text(e)); }).finally(() => { if (wanted) setLoading(false); });
        return () => { wanted = false; };
    }, [asked]);

    const rows = found?.rows ?? [];
    const currencies = [...new Set(rows.map((r) => String(r.currency ?? base)))];
    const several = currencies.length > 1;
    const sums = about.columns.filter((c) => c[3]);
    const total = (key: string, currency?: string) => rows.filter((r) => !currency || (r.currency ?? base) === currency).reduce((all, r) => all + Number(r[key] ?? 0), 0);
    const summed = ([key, , show]: Column) => (show === 'money'
        ? currencies.map((c) => money(total(key, c), c)).join(' + ') || money(0)
        : count.format(total(key)));

    const bars = useMemo(() => {
        if (!about.chart || !found) return [];
        const column = about.columns.find((c) => c[0] === about.chart)!;
        const all = [];
        for (let at = found.from.startOf(found.unit); !at.isAfter(found.to) && all.length <= MOST_BARS; at = at.add(1, found.unit)) {
            const key = at.format(FORMATS[found.unit]);
            // Periods without anything are not in the answer. Amounts in an earlier base currency are left to the table.
            const row = found.rows.find((r) => r.period === key && (r.currency ?? base) === base);
            const value = Number(row?.[about.chart] ?? 0);
            all.push({ key, label: at.format(LABELS[found.unit].replace('DD/MM/YYYY', 'DD/MM')), value, note: `${column[1]} ${shown(value, column[2], base)}` });
        }
        return all;
    }, [found, about]);

    return (
        <PageContainer title={about.title} subTitle={about.note} extra={<Button href={`/admin/api/v1/admin/reports/${name}/export?${asked}`}>Xuất CSV</Button>}>
            {error && <Alert type="error" title={error} style={{ marginBottom: 16 }} />}
            {about.by && (
                <ProCard style={{ marginBottom: 16 }}>
                    <Space wrap size={16}>
                        {about.by === 'qty' ? (
                            <label>Còn từ <InputNumber value={qty} min={0} max={1_000_000} precision={0} onChange={(v) => setQty(v ?? 0)} /> trở xuống</label>
                        ) : (
                            <DatePicker.RangePicker value={range} allowClear={false} format="DD/MM/YYYY" aria-label="Khoảng ngày"
                                onChange={(days) => { if (days?.[0] && days[1]) setRange([dayjs.utc(days[0].format('YYYY-MM-DD')), dayjs.utc(days[1].format('YYYY-MM-DD'))]); }}
                                presets={[
                                    { label: '7 ngày', value: [today.subtract(6, 'day'), today] }, { label: '30 ngày', value: [today.subtract(29, 'day'), today] },
                                    { label: 'Tháng này', value: [today.startOf('month'), today] },
                                    { label: 'Tháng trước', value: [today.subtract(1, 'month').startOf('month'), today.subtract(1, 'month').endOf('month').startOf('day')] },
                                    { label: 'Năm nay', value: [today.startOf('year'), today] },
                                ]} />
                        )}
                        {about.by === 'period' && <Segmented<Unit> value={unit} onChange={setUnit} options={[{ value: 'day', label: 'Ngày' }, { value: 'month', label: 'Tháng' }, { value: 'year', label: 'Năm' }]} />}
                        {about.by !== 'qty' && <Typography.Text type="secondary">Ngày tính theo giờ UTC</Typography.Text>}
                    </Space>
                </ProCard>
            )}
            {rows.length > 0 && sums.length > 0 && (
                <ProCard ghost wrap gutter={[16, 16]} style={{ marginBottom: 16 }}>
                    {sums.filter((c) => ['orders', 'invoices', 'refunds', 'qty', 'tax', 'total', 'customers', 'subscribers', 'reviews', 'carts', 'purchases', 'downloads'].includes(c[0]) || sums.length <= 3).slice(0, 4).map((c) => (
                        <ProCard key={c[0]} ghost colSpan={{ xs: 12, md: 6 }}><StatisticCard statistic={{ title: c[1], value: summed(c) }} /></ProCard>
                    ))}
                </ProCard>
            )}
            {rows.length > 0 && bars.length > 1 && bars.length <= MOST_BARS && (
                <ProCard title={about.columns.find((c) => c[0] === about.chart)![1]} style={{ marginBottom: 16 }}><Bars key={asked} data={bars} /></ProCard>
            )}
            <ProCard>
                <Table<Row> size="small" rowKey={(r) => about.columns.map(([key]) => r[key]).concat(r.currency ?? '').join('\u0000')} loading={loading} dataSource={rows} scroll={{ x: 'max-content' }}
                    locale={{ emptyText: <Empty description="Chưa có gì trong khoảng này" /> }} pagination={{ defaultPageSize: 50, hideOnSinglePage: true }}
                    columns={about.columns.map(([key, title, show]) => {
                        const right = ['money', 'number', 'rating'].includes(show);
                        return {
                            key, title, align: right ? 'right' as const : undefined, render: (_: unknown, r: Row) => shown(r[key], show, String(r.currency ?? base)),
                            sorter: (a: Row, b: Row) => (right ? Number(a[key] ?? 0) - Number(b[key] ?? 0) : String(a[key] ?? '').localeCompare(String(b[key] ?? ''), 'vi')),
                        };
                    })}
                    summary={() => (rows.length > 1 && sums.length > 0 ? (
                        <Table.Summary.Row>
                            {about.columns.map((c, i) => (
                                <Table.Summary.Cell key={c[0]} index={i} align={c[3] ? 'right' : undefined}><strong>{c[3] ? summed(c) : i === 0 ? 'Tổng cộng' : ''}</strong></Table.Summary.Cell>
                            ))}
                        </Table.Summary.Row>
                    ) : null)} />
                {rows.length === 1000 && <Typography.Text type="secondary">Chỉ hiện 1.000 dòng đầu.</Typography.Text>}
                {several && <Typography.Text type="secondary">Tiền tệ gốc đã từng đổi; mỗi loại tiền được cộng riêng.</Typography.Text>}
            </ProCard>
        </PageContainer>
    );
}
