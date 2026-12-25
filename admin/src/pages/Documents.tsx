import { useEffect, useState } from 'react';
import { PageContainer, ProTable } from '@ant-design/pro-components';
import { Alert, App, Button, Descriptions, Drawer, Spin, Table, Typography } from 'antd';
import { Link, useSearchParams } from 'react-router-dom';
import { ACL, get, may, message as text, money, post, time } from '../api';

export type Kind = 'invoices' | 'shipments' | 'creditmemos';
interface Track { title: string; track_number: string }
interface Row { id: number; order_id: number; created_at: number; customer: string; customer_email: string; qty: number; grand_total: number | null; order_currency_code: string; tracks: Track[] }
interface Detail {
    entity_id: number; order_id: number; created_at: number; items: { sku: string; name: string; qty: number; price?: number }[]; tracks?: Track[]; order_currency_code?: string;
    subtotal?: number; discount_amount?: number; tax_amount?: number; shipping_amount?: number; adjustment_positive?: number; adjustment_negative?: number; grand_total?: number;
}

const KINDS: Record<Kind, { title: string; one: string; path: string }> = {
    invoices: { title: 'Hóa đơn', one: 'Hóa đơn', path: 'invoices' },
    shipments: { title: 'Phiếu giao hàng', one: 'Phiếu giao', path: 'shipment' },
    creditmemos: { title: 'Phiếu hoàn tiền', one: 'Phiếu hoàn tiền', path: 'creditmemo' },
};
const tracking = (tracks: Track[] = []) => tracks.map((t) => `${t.title}: ${t.track_number}`).join(', ');
const orderLink = (id: number) => (may(ACL.orders) ? <Link to={`/sales/orders/${id}`}>#{id}</Link> : `#${id}`);

function One({ kind, id }: { kind: Kind; id: number }) {
    const { message } = App.useApp();
    const [found, setFound] = useState<Detail>();
    const [error, setError] = useState('');
    useEffect(() => { get<Detail>(`rest/${KINDS[kind].path}/${id}`).then(setFound, (e) => setError(text(e))); }, [kind, id]);
    if (error) return <Alert type="error" title={error} />;
    if (!found) return <Spin style={{ display: 'block', margin: '40px auto' }} />;
    const show = (value = 0) => money(value, found.order_currency_code);
    const sums: [string, number | undefined][] = [
        ['Tạm tính', found.subtotal], ['Giảm giá', found.discount_amount], ['Thuế', found.tax_amount], ['Phí giao', found.shipping_amount],
        ['Hoàn thêm', found.adjustment_positive || undefined], ['Phí khấu trừ', found.adjustment_negative ? -found.adjustment_negative : undefined], ['Tổng cộng', found.grand_total],
    ];
    const mail = async () => {
        try {
            const sent = await post<boolean>(`rest/${KINDS[kind].path}/${id}/emails`);
            if (sent) message.success('Đã gửi email cho khách');
            else message.warning('Loại email này đang tắt trong Cấu hình.');
        } catch (e) {
            message.error(text(e));
        }
    };
    return (
        <>
            <Descriptions column={1} size="small" style={{ marginBottom: 16 }}>
                <Descriptions.Item label="Đơn hàng">{orderLink(found.order_id)}</Descriptions.Item>
                <Descriptions.Item label="Lúc">{time(found.created_at)}</Descriptions.Item>
                {kind === 'shipments' && <Descriptions.Item label="Vận đơn">{tracking(found.tracks) || '—'}</Descriptions.Item>}
            </Descriptions>
            <Table size="small" rowKey="sku" pagination={false} dataSource={found.items} scroll={{ x: 'max-content' }}
                columns={[
                    { title: 'Sản phẩm', render: (_, i) => <>{i.name}<br /><Typography.Text type="secondary">{i.sku}</Typography.Text></> },
                    { title: 'Số lượng', dataIndex: 'qty', align: 'right' },
                ]} />
            {kind !== 'shipments' && (
                <Descriptions column={1} size="small" bordered style={{ marginTop: 16 }} styles={{ content: { textAlign: 'right' } }}>
                    {sums.filter(([, value]) => value !== undefined).map(([name, value]) => <Descriptions.Item key={name} label={name}>{name === 'Tổng cộng' ? <strong>{show(value)}</strong> : show(value)}</Descriptions.Item>)}
                </Descriptions>
            )}
            {may('Magento_Sales::emails') && <Button style={{ marginTop: 16 }} onClick={mail}>Gửi email cho khách</Button>}
        </>
    );
}

export default function Documents({ kind }: { kind: Kind }) {
    const { message } = App.useApp();
    const [query, setQuery] = useSearchParams();
    const open = Number(query.get('id')) || 0;
    const about = KINDS[kind];
    return (
        <PageContainer title={about.title}>
            <ProTable<Row> rowKey="id" options={{ density: false, setting: false }} pagination={{ defaultPageSize: 20 }} scroll={{ x: 'max-content' }}
                request={async ({ current: page, pageSize: size, q, from, to }) => {
                    const found = await get<{ items: Row[]; total: number }>(`v1/admin/documents/${kind}`, { q, from, to, page, size });
                    return { data: found.items, total: found.total, success: true };
                }}
                onRequestError={(e) => message.error(text(e))}
                columns={[
                    { title: 'Tìm kiếm', dataIndex: 'q', hideInTable: true, fieldProps: { placeholder: kind === 'shipments' ? 'Số phiếu, mã đơn, khách, vận đơn' : 'Số chứng từ, mã đơn, khách' } },
                    { title: 'Số', search: false, render: (_, r) => <a onClick={() => setQuery({ id: String(r.id) })}>#{r.id}</a> },
                    { title: 'Đơn hàng', search: false, render: (_, r) => orderLink(r.order_id) },
                    { title: 'Ngày', dataIndex: 'day', valueType: 'dateRange', hideInTable: true, search: { transform: ([from, to]) => ({ from, to }) } },
                    { title: 'Lúc', search: false, render: (_, r) => time(r.created_at) },
                    { title: 'Khách', search: false, render: (_, r) => <>{r.customer || '—'}{r.customer_email && <><br /><Typography.Text type="secondary">{r.customer_email}</Typography.Text></>}</> },
                    { title: 'Số lượng', dataIndex: 'qty', search: false, align: 'right' },
                    { title: 'Vận đơn', search: false, hidden: kind !== 'shipments', render: (_, r) => tracking(r.tracks) || '—' },
                    { title: 'Tổng tiền', search: false, align: 'right', hidden: kind === 'shipments', render: (_, r) => money(r.grand_total ?? 0, r.order_currency_code) },
                ]} />
            <Drawer title={`${about.one} #${open}`} open={open > 0} size={520} onClose={() => setQuery({})} destroyOnHidden>{open > 0 && <One key={open} kind={kind} id={open} />}</Drawer>
        </PageContainer>
    );
}
