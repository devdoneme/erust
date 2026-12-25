import { useCallback, useEffect, useState } from 'react';
import {
    ModalForm, PageContainer, ProCard, ProFormDigit, ProFormSwitch, ProFormText,
} from '@ant-design/pro-components';
import { Alert, App, Badge, Button, Descriptions, Input, Popconfirm, Space, Spin, Table, Timeline, Typography } from 'antd';
import { Link, useParams } from 'react-router-dom';
import { get, may, message as text, money, ORDER_STATUS, PAYMENTS, post, SHIPPING, time } from '../api';

interface Item {
    item_id: number; sku: string; name: string; price: number;
    qty_ordered: number; qty_invoiced: number; qty_shipped: number; qty_refunded: number; qty_canceled: number;
}
interface Detail {
    entity_id: number; status: string; customer_email: string; order_currency_code: string; shipping_method: string;
    shipping_address: Record<string, unknown>; payment: { method: string; po_number?: string };
    extension_attributes?: { payment_additional_info?: { key: string; value: string }[] };
    subtotal: number; discount_amount: number; tax_amount: number; shipping_amount: number; grand_total: number; items: Item[];
}
interface Comment { entity_id: number; status: string; comment: string; created_at: number }
interface Document { kind: string; id: number; created_at: number; grand_total?: number; tracks: { title: string; track_number: string }[] }

const KINDS: Record<string, string> = { invoice: 'Hóa đơn', shipment: 'Phiếu giao', creditmemo: 'Phiếu hoàn tiền' };

function address(a: Record<string, unknown>): string {
    const street = Array.isArray(a.street) ? a.street.join(', ') : a.street;
    return [[a.firstname, a.lastname].filter(Boolean).join(' '), a.telephone, street, a.city, a.region, a.postcode, a.country_id]
        .filter((part) => typeof part === 'string' && part).join(' · ');
}

/** Quantities per line; a line left at 0 is not part of the document. */
function Quantities({ items, left }: { items: Item[]; left: (i: Item) => number }) {
    return items.filter((i) => left(i) > 0).map((i) => (
        <ProFormDigit key={i.item_id} name={['qty', String(i.item_id)]} label={`${i.sku} — ${i.name}`} extra={`Tối đa ${left(i)}`}
            initialValue={left(i)} min={0} max={left(i)} fieldProps={{ precision: 0 }} />
    ));
}

type Qty = Record<string, number | null>;
interface Action { qty: Qty; notify?: boolean; carrier?: string; track?: string; shipping?: number; more?: number; less?: number; restock?: boolean }
const chosen = (qty: Qty = {}) => Object.entries(qty).filter(([, n]) => n).map(([id, n]) => ({ order_item_id: Number(id), qty: n }));

/** What the shop said about the payment when the order was placed. */
const INFO: Record<string, string> = { title: 'Tên đã hiện cho khách', instructions: 'Hướng dẫn thanh toán', payable_to: 'Người nhận séc', mailing_address: 'Gửi séc đến' };

export default function Order() {
    const { id } = useParams();
    const { message } = App.useApp();
    const [order, setOrder] = useState<Detail>();
    const [comments, setComments] = useState<Comment[]>([]);
    const [documents, setDocuments] = useState<Document[]>([]);
    const [note, setNote] = useState('');
    const [error, setError] = useState('');

    const load = useCallback(async () => {
        try {
            const [o, c, d] = await Promise.all([
                get<Detail>(`rest/orders/${id}`), get<{ items: Comment[] }>(`rest/orders/${id}/comments`),
                get<Document[]>(`v1/admin/orders/${id}/documents`),
            ]);
            setOrder(o);
            setComments(c.items);
            setDocuments(d);
            setError('');
        } catch (e) {
            setError(text(e));
        }
    }, [id]);
    useEffect(() => { void load(); }, [load]);

    /** Returns whether it worked, which closes a dialog. */
    async function run(what: string, path: string, body?: unknown) {
        try {
            await post(path, body);
            message.success(what);
            await load();
            return true;
        } catch (e) {
            message.error(text(e));
            return false;
        }
    }

    if (error) return <PageContainer title={`Đơn #${id}`}><Alert type="error" title={error} /></PageContainer>;
    if (!order) return <Spin style={{ display: 'block', margin: '80px auto' }} />;

    const show = (value: number) => money(value, order.order_currency_code);
    const open = !['canceled', 'closed', 'holded'].includes(order.status);
    const toInvoice = (i: Item) => i.qty_ordered - i.qty_canceled - i.qty_invoiced;
    const toShip = (i: Item) => i.qty_ordered - i.qty_canceled - i.qty_shipped - i.qty_refunded;
    const toRefund = (i: Item) => i.qty_invoiced - i.qty_refunded;
    const some = (left: (i: Item) => number) => open && order.items.some((i) => left(i) > 0);
    const need = (qty: Qty) => {
        if (chosen(qty).length > 0) return true;
        message.warning('Chọn ít nhất một sản phẩm.');
        return false;
    };
    const status = ORDER_STATUS[order.status];

    return (
        <PageContainer
            title={`Đơn #${order.entity_id}`}
            tags={<Badge status={status?.status.toLowerCase() as 'default'} text={status?.text ?? order.status} />}
            breadcrumb={{ items: [{ title: <Link to="/sales/orders">Đơn hàng</Link> }, { title: `#${order.entity_id}` }] }}
            extra={
                <Space wrap>
                    {some(toInvoice) && may('Magento_Sales::invoice') && (
                        <ModalForm<Action> title="Xuất hóa đơn" trigger={<Button type="primary">Xuất hóa đơn</Button>} modalProps={{ destroyOnHidden: true }}
                            onFinish={async (v) => need(v.qty) && run('Đã xuất hóa đơn', `rest/order/${id}/invoice`, { items: chosen(v.qty), notify: !!v.notify })}>
                            <Quantities items={order.items} left={toInvoice} />
                            <ProFormSwitch name="notify" label="Gửi email cho khách" />
                        </ModalForm>
                    )}
                    {some(toShip) && may('Magento_Sales::ship') && (
                        <ModalForm<Action> title="Giao hàng" trigger={<Button type="primary">Giao hàng</Button>} modalProps={{ destroyOnHidden: true }}
                            onFinish={async (v) => need(v.qty) && run('Đã tạo phiếu giao', `rest/order/${id}/ship`, {
                                items: chosen(v.qty), notify: !!v.notify,
                                tracks: v.track ? [{ track_number: v.track, title: v.carrier || 'Vận chuyển', carrier_code: 'custom' }] : [],
                            })}>
                            <Quantities items={order.items} left={toShip} />
                            <ProFormText name="carrier" label="Đơn vị vận chuyển" placeholder="GHN, GHTK, Viettel Post…" />
                            <ProFormText name="track" label="Mã vận đơn" />
                            <ProFormSwitch name="notify" label="Gửi email cho khách" />
                        </ModalForm>
                    )}
                    {some(toRefund) && may('Magento_Sales::creditmemo') && (
                        <ModalForm<Action> title="Hoàn tiền" trigger={<Button>Hoàn tiền</Button>} modalProps={{ destroyOnHidden: true }}
                            submitter={{ searchConfig: { submitText: 'Hoàn tiền' }, submitButtonProps: { danger: true } }}
                            onFinish={async (v) => need(v.qty) && run('Đã hoàn tiền', `rest/order/${id}/refund`, {
                                items: chosen(v.qty), notify: !!v.notify,
                                arguments: {
                                    shipping_amount: v.shipping ?? undefined, adjustment_positive: v.more ?? undefined, adjustment_negative: v.less ?? undefined,
                                    extension_attributes: { return_to_stock_items: v.restock ? chosen(v.qty).map((i) => i.order_item_id) : [] },
                                },
                            })}>
                            <Quantities items={order.items} left={toRefund} />
                            <ProFormDigit name="shipping" label={`Phí giao hoàn lại (${order.order_currency_code})`} tooltip="Để trống: hoàn toàn bộ phần chưa hoàn" min={0} />
                            <ProFormDigit name="more" label="Hoàn thêm" min={0} />
                            <ProFormDigit name="less" label="Phí khấu trừ" min={0} />
                            <ProFormSwitch name="restock" label="Nhập lại kho" />
                            <ProFormSwitch name="notify" label="Gửi email cho khách" />
                        </ModalForm>
                    )}
                    {['pending', 'processing'].includes(order.status) && may('Magento_Sales::hold') && (
                        <Button onClick={() => run('Đã tạm giữ đơn', `rest/orders/${id}/hold`)}>Tạm giữ</Button>
                    )}
                    {order.status === 'holded' && may('Magento_Sales::unhold') && (
                        <Button type="primary" onClick={() => run('Đã bỏ tạm giữ', `rest/orders/${id}/unhold`)}>Bỏ tạm giữ</Button>
                    )}
                    {order.status === 'pending' && may('Magento_Sales::cancel') && (
                        <Popconfirm title="Hủy đơn này?" description="Hàng được trả lại kho; không hoàn tác được." okText="Hủy đơn" cancelText="Không"
                            okButtonProps={{ danger: true }} onConfirm={() => run('Đã hủy đơn', `rest/orders/${id}/cancel`)}>
                            <Button danger>Hủy đơn</Button>
                        </Popconfirm>
                    )}
                </Space>
            }
        >
            <ProCard direction="column" ghost gutter={[0, 16]}>
                <ProCard>
                    <Descriptions column={{ xs: 1, md: 2 }}>
                        <Descriptions.Item label="Email">{order.customer_email}</Descriptions.Item>
                        <Descriptions.Item label="Thanh toán">
                            {(PAYMENTS[order.payment.method] ?? order.payment.method) + (order.payment.po_number ? ` (${order.payment.po_number})` : '')}
                        </Descriptions.Item>
                        {order.extension_attributes?.payment_additional_info?.map(({ key, value }) => (
                            <Descriptions.Item key={key} label={INFO[key] ?? key}><span style={{ whiteSpace: 'pre-line' }}>{value}</span></Descriptions.Item>
                        ))}
                        <Descriptions.Item label="Địa chỉ giao">{address(order.shipping_address) || '—'}</Descriptions.Item>
                        <Descriptions.Item label="Vận chuyển">{SHIPPING[order.shipping_method] ?? (order.shipping_method || '—')}</Descriptions.Item>
                    </Descriptions>
                </ProCard>
                <ProCard title="Sản phẩm">
                    <Table size="small" rowKey="item_id" pagination={false} dataSource={order.items} scroll={{ x: 'max-content' }}
                        columns={[
                            { title: 'SKU', dataIndex: 'sku' },
                            { title: 'Tên', dataIndex: 'name' },
                            { title: 'Đơn giá', align: 'right', render: (_, i) => show(i.price) },
                            { title: 'Đặt', dataIndex: 'qty_ordered', align: 'right' },
                            { title: 'Hóa đơn', dataIndex: 'qty_invoiced', align: 'right' },
                            { title: 'Đã giao', dataIndex: 'qty_shipped', align: 'right' },
                            { title: 'Hoàn', dataIndex: 'qty_refunded', align: 'right' },
                            { title: 'Hủy', dataIndex: 'qty_canceled', align: 'right' },
                        ]}
                        summary={() => ([
                            ['Tạm tính', order.subtotal], ['Giảm giá', order.discount_amount], ['Thuế', order.tax_amount],
                            ['Phí giao', order.shipping_amount], ['Tổng cộng', order.grand_total],
                        ] as [string, number][]).map(([name, value]) => (
                            <Table.Summary.Row key={name}>
                                <Table.Summary.Cell index={0} colSpan={7} align="right">{name}</Table.Summary.Cell>
                                <Table.Summary.Cell index={1} align="right">
                                    <Typography.Text strong={name === 'Tổng cộng'}>{show(value)}</Typography.Text>
                                </Table.Summary.Cell>
                            </Table.Summary.Row>
                        ))}
                    />
                </ProCard>
                <ProCard title="Chứng từ">
                    {documents.length === 0 ? <Typography.Text type="secondary">Chưa có hóa đơn hay phiếu giao.</Typography.Text> : (
                        <Table size="small" rowKey={(d) => `${d.kind}${d.id}`} pagination={false} dataSource={documents} scroll={{ x: 'max-content' }} columns={[
                            { title: 'Loại', render: (_, d) => `${KINDS[d.kind]} #${d.id}` },
                            { title: 'Lúc', render: (_, d) => time(d.created_at) },
                            { title: 'Số tiền', align: 'right', render: (_, d) => (d.grand_total == null ? '—' : show(d.grand_total)) },
                            { title: 'Vận đơn', render: (_, d) => d.tracks.map((t) => `${t.title}: ${t.track_number}`).join(', ') || '—' },
                        ]} />
                    )}
                </ProCard>
                <ProCard title="Ghi chú">
                    {may('Magento_Sales::comment') && (
                        <Space.Compact style={{ width: '100%', marginBottom: 16 }}>
                            <Input value={note} maxLength={1000} placeholder="Ghi chú nội bộ" onChange={(e) => setNote(e.target.value)} />
                            <Button disabled={!note.trim()} onClick={async () => {
                                if (await run('Đã lưu ghi chú', `rest/orders/${id}/comments`, { statusHistory: { comment: note } })) setNote('');
                            }}>Lưu</Button>
                        </Space.Compact>
                    )}
                    <Timeline items={comments.map((c) => ({
                        key: c.entity_id, content: <><Typography.Text type="secondary">{time(c.created_at)}</Typography.Text><div>{c.comment}</div></>,
                    }))} />
                </ProCard>
            </ProCard>
        </PageContainer>
    );
}
