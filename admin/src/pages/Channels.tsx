import { useRef, useState } from 'react';
import { type ActionType, ModalForm, PageContainer, ProFormDigit, ProFormSelect, ProFormSwitch, ProFormText, ProTable } from '@ant-design/pro-components';
import { PlusOutlined } from '@ant-design/icons';
import { App, Button, Tag, Tooltip } from 'antd';
import { CHANNELS, get, message as text, post, time } from '../api';

interface Listing {
    sku: string; channel: string; external_item_id: string; external_sku_id: string; channel_price?: number;
    sync_enabled: boolean; last_synced_qty?: number; last_synced_at?: number; last_error?: string;
}
interface Order {
    channel: string; order: string; state: string; status: string; created_at: number; unknown_lines: unknown[];
    lines: { sku: string; qty: number; oversold: number; status: string }[];
}

const MARKETS = ['shopee', 'tiktok', 'lazada'].map((value) => ({ value, label: CHANNELS[value] }));
const name = (channel: string) => CHANNELS[channel] ?? channel;

function ListingForm({ listing, trigger, saved }: { listing?: Listing; trigger: React.ReactElement; saved: () => void }) {
    const { message } = App.useApp();
    return (
        <ModalForm title={listing ? `Liên kết ${listing.sku}` : 'Liên kết sản phẩm với sàn'} width={480} trigger={trigger} modalProps={{ destroyOnHidden: true }}
            initialValues={listing ?? { sync_enabled: true }}
            onFinish={async (v) => {
                try {
                    await post('v1/channels/listings', { ...listing && { sku: listing.sku, channel: listing.channel }, ...v, external_sku_id: v.external_sku_id ?? '' });
                    message.success('Đã lưu, tồn kho sẽ được đẩy lên sàn');
                    saved();
                    return true;
                } catch (e) {
                    message.error(text(e));
                    return false;
                }
            }}>
            <ProFormText name="sku" label="SKU" disabled={!!listing} rules={[{ required: true }]} />
            <ProFormSelect name="channel" label="Sàn" options={MARKETS} disabled={!!listing} rules={[{ required: true }]} />
            <ProFormText name="external_item_id" label="Mã sản phẩm trên sàn" rules={[{ required: true }]} />
            <ProFormText name="external_sku_id" label="Mã phân loại trên sàn" tooltip="TikTok và Lazada bắt buộc" />
            <ProFormDigit name="channel_price" label="Giá trên sàn" tooltip="Theo tiền tệ của sàn. Để trống: không đổi giá trên sàn" min={0.01} />
            <ProFormSwitch name="sync_enabled" label="Tự đồng bộ tồn kho" />
        </ModalForm>
    );
}

const STATES: Record<string, { text: string; color: string }> = {
    open: { text: 'Chờ giao', color: 'orange' }, shipped: { text: 'Đã giao', color: 'green' }, cancelled: { text: 'Đã hủy', color: 'default' },
};

export default function Channels() {
    const table = useRef<ActionType>(null);
    const [tab, setTab] = useState('listings');
    return (
        <PageContainer title="Kênh bán" tabActiveKey={tab} onTabChange={setTab}
            tabList={[{ key: 'listings', tab: 'Liên kết sản phẩm' }, { key: 'orders', tab: 'Đơn từ sàn' }]}>
            {tab === 'listings' ? (
                <ProTable<Listing> key="listings" actionRef={table} rowKey={(r) => `${r.channel}${r.sku}`} search={false} scroll={{ x: 'max-content' }}
                    toolBarRender={() => [<ListingForm key="new" saved={() => table.current?.reload()} trigger={<Button type="primary" icon={<PlusOutlined />}>Thêm liên kết</Button>} />]}
                    request={async () => ({ data: await get<Listing[]>('v1/channels/listings'), success: true })}
                    columns={[
                        { title: 'SKU', dataIndex: 'sku' },
                        { title: 'Sàn', render: (_, r) => name(r.channel) },
                        { title: 'Mã trên sàn', render: (_, r) => [r.external_item_id, r.external_sku_id].filter(Boolean).join(' / ') },
                        { title: 'Giá trên sàn', align: 'right', render: (_, r) => r.channel_price?.toLocaleString('vi-VN') ?? '—' },
                        { title: 'Tồn đã đẩy', align: 'right', render: (_, r) => r.last_synced_qty ?? '—' },
                        { title: 'Lần cuối', render: (_, r) => time(r.last_synced_at) },
                        {
                            title: 'Đồng bộ', render: (_, r) => (r.last_error ? <Tooltip title={r.last_error}><Tag color="red">Lỗi</Tag></Tooltip>
                                : <Tag color={r.sync_enabled ? 'green' : 'default'}>{r.sync_enabled ? 'Bật' : 'Tắt'}</Tag>),
                        },
                        { title: '', render: (_, r) => <ListingForm listing={r} saved={() => table.current?.reload()} trigger={<a>Sửa</a>} /> },
                    ]} />
            ) : (
                <ProTable<Order> key="orders" rowKey={(r) => `${r.channel}${r.order}`} search={false} scroll={{ x: 'max-content' }}
                    headerTitle="200 đơn gần nhất"
                    request={async () => ({ data: await get<Order[]>('v1/channels/orders'), success: true })}
                    columns={[
                        { title: 'Lúc', render: (_, r) => time(r.created_at) },
                        { title: 'Sàn', render: (_, r) => name(r.channel) },
                        { title: 'Mã đơn', dataIndex: 'order' },
                        { title: 'Trạng thái', render: (_, r) => <Tooltip title={`Trên sàn: ${r.status}`}><Tag color={STATES[r.state]?.color}>{STATES[r.state]?.text ?? r.state}</Tag></Tooltip> },
                        {
                            title: 'Sản phẩm', render: (_, r) => (
                                <>
                                    {r.lines.map((l) => <div key={l.sku}>{l.sku} × {l.qty} {l.oversold > 0 && <Tag color="red">thiếu {l.oversold}</Tag>}</div>)}
                                    {r.unknown_lines.length > 0 && <Tag color="orange">{r.unknown_lines.length} dòng chưa liên kết SKU</Tag>}
                                </>
                            ),
                        },
                    ]} />
            )}
        </PageContainer>
    );
}
