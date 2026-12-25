import { useEffect, useState } from 'react';
import { PageContainer, ProCard, StatisticCard } from '@ant-design/pro-components';
import { Alert, Empty, Segmented, Table } from 'antd';
import dayjs from 'dayjs';
import utc from 'dayjs/plugin/utc';
import { Link } from 'react-router-dom';
import { ACL, get, may, message, money } from '../api';
import { Bars } from '../Bars';

dayjs.extend(utc);

interface Summary { orders?: { pending: number; to_ship: number; held: number }; oversold?: number; sync_errors?: number }
interface Day { period: string; orders_count: number; total_income_amount: number }
interface Seller { sku: string; name: string; qty_ordered: number }
interface Low { sku: string; name: string; qty: number }

export default function Dashboard() {
    const [days, setDays] = useState(7);
    const [summary, setSummary] = useState<Summary>({});
    const [sales, setSales] = useState<Day[]>([]);
    const [best, setBest] = useState<Seller[]>([]);
    const [low, setLow] = useState<Low[]>([]);
    const [error, setError] = useState('');

    useEffect(() => {
        const failed = (e: unknown) => setError(message(e));
        get<Summary>('v1/admin/summary').then(setSummary, failed);
        if (may(ACL.lowStock)) get<Low[]>('rest/stockItems/lowStock', { qty: 5 }).then((all) => setLow(all.slice(0, 50)), failed);
    }, []);

    useEffect(() => {
        if (!may(ACL.reports)) return;
        // The reports count in UTC days.
        const to = dayjs.utc(), from = to.subtract(days - 1, 'day');
        const period = { from: from.format('YYYY-MM-DD'), to: to.format('YYYY-MM-DD') };
        const failed = (e: unknown) => setError(message(e));
        get<{ items: Day[] }>('rest/reports/sales', period).then(({ items }) => {
            // Days without orders are not in the report.
            setSales(Array.from({ length: days }, (_, i) => {
                const day = from.add(i, 'day').format('YYYY-MM-DD');
                return items.find((d) => d.period === day) ?? { period: day, orders_count: 0, total_income_amount: 0 };
            }));
        }, failed);
        get<{ items: Seller[] }>('rest/reports/bestsellers', period).then(({ items }) => setBest(items.slice(0, 10)), failed);
    }, [days]);

    const income = sales.reduce((sum, d) => sum + d.total_income_amount, 0);
    const orders = sales.reduce((sum, d) => sum + d.orders_count, 0);
    const tile = (title: string, value: number | string | undefined, link: string) =>
        value === undefined ? null : <StatisticCard key={title} statistic={{ title, value, formatter: (v) => <Link to={link}>{v}</Link> }} />;

    return (
        <PageContainer title="Tổng quan">
            {error && <Alert type="error" title={error} closable style={{ marginBottom: 16 }} />}
            <ProCard gutter={[16, 16]} ghost wrap>
                {[
                    tile('Đơn chờ xử lý', summary.orders?.pending, '/sales/orders?status=pending'),
                    tile('Đơn chưa giao', summary.orders?.to_ship, '/sales/orders'),
                    tile('Cảnh báo bán vượt', summary.oversold, '/catalog/stock?tab=alerts'),
                    tile('Lỗi đồng bộ sàn', summary.sync_errors, '/sales/channels'),
                ].filter(Boolean).map((card, i) => <ProCard key={i} ghost colSpan={{ xs: 12, md: 6 }}>{card}</ProCard>)}
            </ProCard>
            {may(ACL.reports) && (
                <ProCard
                    style={{ marginTop: 16 }}
                    title="Doanh thu theo ngày"
                    subTitle={`${money(income)} · ${orders} đơn · giờ UTC, không tính đơn đã hủy`}
                    extra={<Segmented value={days} onChange={setDays} options={[{ value: 7, label: '7 ngày' }, { value: 30, label: '30 ngày' }]} />}
                >
                    {orders === 0 ? <Empty description="Chưa có đơn trong khoảng này" /> : (
                        <Bars data={sales.map((d) => ({
                            key: d.period, label: dayjs(d.period).format('DD/MM'), value: d.total_income_amount,
                            note: `${money(d.total_income_amount)} · ${d.orders_count} đơn`,
                        }))} />
                    )}
                </ProCard>
            )}
            <ProCard gutter={[16, 16]} ghost wrap style={{ marginTop: 16 }}>
                {may(ACL.reports) && (
                    <ProCard title="Bán chạy" colSpan={{ xs: 24, lg: 12 }}>
                        <Table size="small" rowKey="sku" pagination={false} dataSource={best} scroll={{ x: true }} columns={[
                            { title: 'SKU', dataIndex: 'sku' }, { title: 'Sản phẩm', dataIndex: 'name' },
                            { title: 'Đã bán', dataIndex: 'qty_ordered', align: 'right' },
                        ]} />
                    </ProCard>
                )}
                {may(ACL.lowStock) && (
                    <ProCard title="Sắp hết hàng (còn từ 5 trở xuống)" colSpan={{ xs: 24, lg: 12 }}>
                        <Table size="small" rowKey="sku" pagination={{ pageSize: 10, hideOnSinglePage: true }} dataSource={low} scroll={{ x: true }} columns={[
                            { title: 'SKU', dataIndex: 'sku' }, { title: 'Sản phẩm', dataIndex: 'name' },
                            { title: 'Còn', dataIndex: 'qty', align: 'right' },
                        ]} />
                    </ProCard>
                )}
            </ProCard>
        </PageContainer>
    );
}
