import { useEffect, useRef, useState } from 'react';
import { type ActionType, PageContainer, ProTable } from '@ant-design/pro-components';
import { Alert, App, Tag, Tooltip, Typography } from 'antd';
import { CHANNELS, get, message as text, post, time } from '../../api';

const STATES = { pending: 'Đang chờ', processed: 'Đã xử lý', failed: 'Bị lỗi' };
type State = keyof typeof STATES;
const Shown = ({ of }: { of: State }) => <Tag color={{ pending: 'gold', processed: 'green', failed: 'red' }[of]}>{STATES[of]}</Tag>;
const TYPES: Record<string, string> = { STOCK_CHANGED: 'Tồn kho thay đổi', PRICE_CHANGED: 'Giá thay đổi' };
const paged = async <T,>(path: string, { current, pageSize, ...more }: { current?: number; pageSize?: number; q?: unknown; status?: unknown }) => {
    const found = await get<{ items: T[]; total: number }>(path, { page: current, size: pageSize, q: more.q, status: more.status });
    return { data: found.items, total: found.total, success: true };
};

interface Event { id: number; type: string; sku?: string; payload: unknown; status: State; created_at: number }

export function EventList() {
    return (
        <PageContainer title="Danh sách sự kiện" subTitle="Thay đổi của cửa hàng cần báo cho các sàn. Sự kiện đã xử lý được giữ 7 ngày">
            <ProTable<Event> rowKey="id" scroll={{ x: 'max-content' }} request={({ current, pageSize, status }) => paged<Event>('v1/admin/system/events', { current, pageSize, status })}
                columns={[
                    { title: 'Lúc', search: false, render: (_, e) => time(e.created_at) },
                    { title: 'Loại', search: false, render: (_, e) => TYPES[e.type] ?? e.type },
                    { title: 'SKU', search: false, render: (_, e) => e.sku ?? '—' },
                    { title: 'Nội dung', search: false, render: (_, e) => <Typography.Text code>{JSON.stringify(e.payload)}</Typography.Text> },
                    { title: 'Trạng thái', dataIndex: 'status', valueEnum: STATES, render: (_, e) => <Shown of={e.status} /> },
                ]} />
        </PageContainer>
    );
}

interface Status { worker_running: boolean; items: { direction: 'in' | 'out'; name: string; pending: number; processed: number; failed: number; oldest_pending_at?: number; last_at?: number }[] }

export function EventStatus() {
    const { message } = App.useApp();
    const [found, setFound] = useState<Status>();
    useEffect(() => { get<Status>('v1/admin/system/events/status').then(setFound, (e) => message.error(text(e))); }, []);
    return (
        <PageContainer title="Tình trạng sự kiện">
            {found && !found.worker_running && <Alert type="warning" showIcon style={{ marginBottom: 16 }} title="Bộ đồng bộ kho không chạy" description="Sự kiện sẽ chờ cho đến khi chạy lệnh erust inventory:work." />}
            <ProTable<Status['items'][number]> rowKey={(r) => r.direction + r.name} search={false} options={false} pagination={false} loading={!found} dataSource={found?.items} scroll={{ x: 'max-content' }}
                columns={[
                    { title: 'Hướng', render: (_, r) => (r.direction === 'out' ? 'Gửi đi' : 'Nhận về') },
                    { title: 'Loại', render: (_, r) => (r.direction === 'out' ? TYPES[r.name] ?? r.name : `Đơn từ ${CHANNELS[r.name] ?? r.name}`) },
                    { title: 'Đang chờ', dataIndex: 'pending', align: 'right' }, { title: 'Đã xử lý', dataIndex: 'processed', align: 'right' }, { title: 'Bị lỗi', dataIndex: 'failed', align: 'right' },
                    { title: 'Chờ lâu nhất từ', render: (_, r) => time(r.oldest_pending_at) }, { title: 'Gần nhất', render: (_, r) => time(r.last_at) },
                ]} />
        </PageContainer>
    );
}

interface Provider { name: string; enabled: boolean; has_keys: boolean; webhook: string; listings: number; sync_errors: number; received: number; last_received_at?: number }

export function EventProviders() {
    return (
        <PageContainer title="Nguồn sự kiện" subTitle="Các sàn nhận và gửi sự kiện. Khóa kết nối đặt trong file .env của máy chủ">
            <ProTable<Provider> rowKey="name" search={false} pagination={false} scroll={{ x: 'max-content' }} request={async () => ({ data: await get<Provider[]>('v1/admin/system/events/providers'), success: true })}
                columns={[
                    { title: 'Sàn', render: (_, p) => CHANNELS[p.name] ?? p.name },
                    { title: 'Trạng thái', render: (_, p) => (!p.enabled ? <Tag>Chưa bật</Tag> : p.has_keys ? <Tag color="green">Đang dùng</Tag> : <Tag color="red">Thiếu khóa kết nối</Tag>) },
                    { title: 'Địa chỉ webhook', render: (_, p) => <Typography.Text code copyable={{ text: window.location.origin + p.webhook }}>{p.webhook}</Typography.Text> },
                    { title: 'Sản phẩm liên kết', dataIndex: 'listings', align: 'right' }, { title: 'Lỗi đồng bộ', dataIndex: 'sync_errors', align: 'right' },
                    { title: 'Webhook đã nhận', dataIndex: 'received', align: 'right' }, { title: 'Nhận gần nhất', render: (_, p) => time(p.last_received_at) },
                ]} />
        </PageContainer>
    );
}

interface Webhook { id: number; channel: string; order: string; status: State; attempts: number; next_attempt_at: number; error?: string; created_at: number }

export function Webhooks() {
    const { message } = App.useApp();
    const table = useRef<ActionType>(null);
    const retry = async (id: number) => {
        try {
            if (await post<boolean>(`v1/admin/system/webhooks/${id}/retry`)) message.success('Đã xử lý xong');
            else message.warning('Vẫn chưa được, máy chủ sẽ tự thử lại');
        } catch (e) {
            message.error(text(e));
        }
        table.current?.reload();
    };
    return (
        <PageContainer title="Nhật ký webhook" subTitle="Tin báo đơn hàng các sàn gửi về. Tin đã xử lý được giữ 30 ngày">
            <ProTable<Webhook> actionRef={table} rowKey="id" scroll={{ x: 'max-content' }} request={({ current, pageSize, q, status }) => paged<Webhook>('v1/admin/system/webhooks', { current, pageSize, q, status })}
                columns={[
                    { title: 'Mã đơn', dataIndex: 'q', hideInTable: true },
                    { title: 'Lúc', search: false, render: (_, w) => time(w.created_at) },
                    { title: 'Sàn', search: false, render: (_, w) => CHANNELS[w.channel] ?? w.channel },
                    { title: 'Mã đơn', search: false, dataIndex: 'order' },
                    { title: 'Trạng thái', dataIndex: 'status', valueEnum: STATES, render: (_, w) => <Tooltip title={w.error}><span><Shown of={w.status} /></span></Tooltip> },
                    { title: 'Số lần thử', search: false, dataIndex: 'attempts', align: 'right' },
                    { title: 'Thử lại lúc', search: false, render: (_, w) => (w.status === 'pending' ? time(w.next_attempt_at) : '—') },
                    { title: '', search: false, render: (_, w) => (w.status === 'processed' ? null : <a onClick={() => retry(w.id)}>Thử lại ngay</a>) },
                ]} />
        </PageContainer>
    );
}
